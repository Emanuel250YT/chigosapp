//! A photo or video the phone sends in HD reaches linked devices as two messages: the standard
//! one and, about a second later, a copy in better quality tied to it. This tells a copy from a
//! message of its own and says which message it belongs to, so the chat shows one photo, in the
//! best quality there is. The store keeps the copies apart (`crate::db::copies`).

use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use wa::context_info::PairedMediaType as Paired;
use wa::message_association::AssociationType as Tie;

/// How far apart a message and its copy may be: the copy is uploaded after it, which takes a
/// while for a video on a slow connection.
pub const APART: i64 = 900;
/// A copy is never this much older than its message.
pub const BEFORE: i64 = 5;

/// What a copy is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The same photo with more detail.
    HdPhoto,
    /// The same video with more detail.
    HdVideo,
    /// The same photo or video for other devices (another codec, the original file, the few
    /// seconds of a motion photo): the message itself is what is shown.
    Other,
}

impl Kind {
    /// Whether it is shown instead of its message's own media.
    pub fn better(self) -> bool {
        self != Kind::Other
    }
}

/// A message that is another one's copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOf {
    pub kind: Kind,
    /// The message it belongs to, when it says so.
    pub parent: Option<String>,
}

/// Whether `message` (as it arrived, with its wrappers) is a copy, and of which message.
pub fn of(message: &wa::Message) -> Option<CopyOf> {
    let tie = tie_of(message);
    let kind = match tie.and_then(|tie| tie.association_type) {
        Some(Tie::HD_IMAGE_DUAL_UPLOAD) => Some(Kind::HdPhoto),
        Some(Tie::HD_VIDEO_DUAL_UPLOAD) => Some(Kind::HdVideo),
        Some(
            Tie::MOTION_PHOTO
            | Tie::HEVC_VIDEO_DUAL_UPLOAD
            | Tie::AV1_VIDEO_DUAL_UPLOAD
            | Tie::STREAMED_HD_VIDEO_DUAL_UPLOAD
            | Tie::ORIGINAL_VIDEO_DUAL_UPLOAD
            | Tie::ORIGINAL_IMAGE_DUAL_UPLOAD,
        ) => Some(Kind::Other),
        _ => None,
    };
    // An album's photos are tied to it too, and an HD copy may name only what it is.
    let (kind, tied) = match kind {
        Some(kind) => (kind, true),
        None => (marked(message)?, false),
    };
    let parent = tie
        .filter(|_| tied)
        .and_then(|tie| tie.parent_message_key.as_option())
        .and_then(|key| key.id.clone())
        .filter(|id| !id.is_empty());
    Some(CopyOf { kind, parent })
}

/// The kind of copy a stored message is marked as (its tie is not stored with it).
pub fn marked(message: &wa::Message) -> Option<Kind> {
    match message.context_info()?.paired_media_type? {
        Paired::HD_IMAGE_CHILD => Some(Kind::HdPhoto),
        Paired::HD_VIDEO_CHILD => Some(Kind::HdVideo),
        Paired::MOTION_PHOTO_CHILD
        | Paired::HEVC_VIDEO_CHILD
        | Paired::AV1_VIDEO_CHILD
        | Paired::STREAMED_VIDEO_CHILD
        | Paired::ORIGINAL_VIDEO_CHILD
        | Paired::ORIGINAL_IMAGE_CHILD => Some(Kind::Other),
        _ => None,
    }
}

/// Whether a message marked `parent` can be the one a copy marked `copy` belongs to.
fn pairs(copy: Paired, parent: Paired) -> bool {
    match copy {
        Paired::HD_IMAGE_CHILD | Paired::ORIGINAL_IMAGE_CHILD => parent == Paired::SD_IMAGE_PARENT,
        Paired::HD_VIDEO_CHILD | Paired::ORIGINAL_VIDEO_CHILD => parent == Paired::SD_VIDEO_PARENT,
        Paired::MOTION_PHOTO_CHILD => parent == Paired::MOTION_PHOTO_PARENT,
        Paired::HEVC_VIDEO_CHILD => parent == Paired::HEVC_VIDEO_PARENT,
        Paired::AV1_VIDEO_CHILD => parent == Paired::AV1_VIDEO_PARENT,
        Paired::STREAMED_VIDEO_CHILD => parent == Paired::STREAMED_VIDEO_PARENT,
        _ => false,
    }
}

/// The tie to another message, at whatever level of the wrappers it is.
fn tie_of(message: &wa::Message) -> Option<&wa::MessageAssociation> {
    let mut level = message;
    // Wrapped a few levels deep at most: ours from the phone, disappearing, the copy itself.
    for _ in 0..6 {
        if let Some(tie) = level
            .message_context_info
            .as_option()
            .and_then(|context| context.message_association.as_option())
        {
            return Some(tie);
        }
        level = level
            .associated_child_message
            .as_option()
            .and_then(|wrapped| wrapped.message.as_option())
            .or_else(|| {
                level
                    .device_sent_message
                    .as_option()
                    .and_then(|wrapped| wrapped.message.as_option())
            })
            .or_else(|| {
                level
                    .ephemeral_message
                    .as_option()
                    .and_then(|wrapped| wrapped.message.as_option())
            })?;
    }
    None
}

/// Whether a copy that names its message shows what that one does. Both are written by their
/// sender, who could otherwise put another picture in the place of one already seen, or make a
/// message vanish: a copy is a photo or video sent right after its message, of the same kind
/// and proportions, and with the same small picture. What cannot be told apart is no copy: a
/// real one says its size, and comes with a small picture whenever its message does. Only one
/// that is never shown (not `better`) may be of another kind: a motion photo's few seconds.
/// Times are the server's.
pub fn belongs(better: bool, copy: (&wa::Message, i64), message: (&wa::Message, i64)) -> bool {
    let (Some(one), Some(other)) = (Shown::of(copy.0), Shown::of(message.0)) else {
        return false;
    };
    let shape = if one.photo == other.photo {
        one.sized() && other.sized() && same_shape(one.size, other.size)
    } else {
        !better
    };
    shape
        && (-BEFORE..=APART).contains(&(copy.1 - message.1))
        && match (one.thumb, other.thumb) {
            (None, None) => true,
            (Some(one), Some(other)) => match (shrink(&one), shrink(&other)) {
                (Some(one), Some(other)) => difference(&one, &other) < ALIKE,
                _ => false,
            },
            _ => false,
        }
}

/// What a photo or video says of itself.
struct Shown {
    photo: bool,
    size: (u32, u32),
    thumb: Option<Vec<u8>>,
}

impl Shown {
    /// `None` for any other message.
    fn of(message: &wa::Message) -> Option<Self> {
        let base = message.get_base_message();
        let (photo, width, height, thumb) = if let Some(image) = base.image_message.as_option() {
            (true, image.width, image.height, &image.jpeg_thumbnail)
        } else {
            let video = base.video_message.as_option()?;
            (false, video.width, video.height, &video.jpeg_thumbnail)
        };
        Some(Self {
            photo,
            size: (width.unwrap_or(0), height.unwrap_or(0)),
            thumb: thumb
                .as_deref()
                .filter(|thumb| !thumb.is_empty())
                .map(<[u8]>::to_vec),
        })
    }

    fn sized(&self) -> bool {
        self.size.0 > 0 && self.size.1 > 0
    }
}

/// Whether two sizes have the same proportions, as far as they are known.
fn same_shape(one: (u32, u32), other: (u32, u32)) -> bool {
    let shape = |(w, h): (u32, u32)| (w > 0 && h > 0).then(|| w as f32 / h as f32);
    match (shape(one), shape(other)) {
        (Some(one), Some(other)) => (one - other).abs() < 0.03,
        _ => true,
    }
}

/// What tells which message a copy belongs to when it does not say it.
#[derive(Clone, Debug)]
pub struct Look {
    pub id: String,
    pub ts: i64,
    paired: Paired,
    size: (u32, u32),
    picture: Option<Picture>,
}

/// A picture shrunk to 16×16 grays, to compare how alike two are.
type Picture = [u8; 256];

fn shrink(bytes: &[u8]) -> Option<Picture> {
    let image = crate::playback::picture::decode(bytes).ok()?;
    let small = image
        .resize_exact(16, 16, image::imageops::FilterType::Triangle)
        .to_luma8();
    small.into_raw().try_into().ok()
}

/// How different two pictures are, 0 to 255 on average.
fn difference(a: &Picture, b: &Picture) -> u32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| u32::from(a.abs_diff(*b)))
        .sum::<u32>()
        / 256
}

/// Copies of one picture differ by less than this; other pictures of the same chat by more.
const ALIKE: u32 = 8;

impl Look {
    /// `None` when the message is not one of a pair. `preview` gives a downloaded file's small
    /// picture, for messages that came without one.
    pub fn of(
        id: &str,
        ts: i64,
        message: &wa::Message,
        preview: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Self> {
        let paired = message
            .context_info()?
            .paired_media_type
            .filter(|paired| *paired != Paired::NOT_PAIRED_MEDIA)?;
        let shown = Shown::of(message)?;
        let picture = shown
            .thumb
            .as_deref()
            .and_then(shrink)
            .or_else(|| preview().as_deref().and_then(shrink));
        Some(Self {
            id: id.to_owned(),
            ts,
            paired,
            size: shown.size,
            picture,
        })
    }

    pub fn is_copy(&self) -> bool {
        !matches!(
            self.paired,
            Paired::SD_IMAGE_PARENT
                | Paired::SD_VIDEO_PARENT
                | Paired::MOTION_PHOTO_PARENT
                | Paired::HEVC_VIDEO_PARENT
                | Paired::AV1_VIDEO_PARENT
                | Paired::STREAMED_VIDEO_PARENT
        )
    }

    /// Whether `parent` could be the message this copy belongs to: of its kind, sent right
    /// before it and, for photos, with the same proportions.
    pub fn may_belong_to(&self, parent: &Look) -> bool {
        pairs(self.paired, parent.paired)
            && (-BEFORE..=APART).contains(&(self.ts - parent.ts))
            && self.same_shape(parent)
    }

    fn same_shape(&self, other: &Look) -> bool {
        let photo = matches!(
            self.paired,
            Paired::HD_IMAGE_CHILD | Paired::ORIGINAL_IMAGE_CHILD
        );
        !photo || same_shape(self.size, other.size)
    }
}

/// Which of `parents` (those [`Look::may_belong_to`] allows) a copy belongs to: the one whose
/// picture is the same, or the only one there is when there is no picture to tell.
pub fn likeliest<'a>(copy: &Look, parents: &[&'a Look]) -> Option<&'a Look> {
    if let Some(picture) = &copy.picture {
        let best = parents
            .iter()
            .filter_map(|parent| Some((difference(picture, parent.picture.as_ref()?), *parent)))
            .min_by_key(|(difference, _)| *difference);
        if let Some((difference, parent)) = best
            && difference < ALIKE
        {
            return Some(parent);
        }
        // None looks the same: it can only be one without a picture.
        let mut unseen = parents.iter().filter(|parent| parent.picture.is_none());
        return match (unseen.next(), unseen.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        };
    }
    match parents {
        [only] => Some(only),
        _ => None,
    }
}

/// What becomes of the copies stored as messages of their own, by an earlier version or because
/// theirs had not arrived.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sorted {
    /// Each copy and the message it belongs to.
    pub matched: Vec<(String, String)>,
    /// Copies whose message is stored but could be one of several.
    pub unknown: Vec<String>,
}

/// Sorts what one person sent to one chat: every copy is another message's, so as many as there
/// are messages to belong to stop being messages of their own.
pub fn sort(looks: &[Look]) -> Sorted {
    let mut sorted = Sorted::default();
    let mut taken: std::collections::HashSet<&str> = Default::default();
    let mut copies: Vec<&Look> = looks.iter().filter(|look| look.is_copy()).collect();
    // Those with a picture first: what they take leaves less to choose from for the others.
    copies.sort_by_key(|copy| (copy.picture.is_none(), copy.ts));
    let mut left = Vec::new();
    for copy in copies {
        let parents: Vec<&Look> = looks
            .iter()
            .filter(|look| !look.is_copy() && !taken.contains(look.id.as_str()))
            .filter(|parent| copy.may_belong_to(parent))
            .collect();
        match likeliest(copy, &parents) {
            Some(parent) => {
                taken.insert(&parent.id);
                sorted.matched.push((copy.id.clone(), parent.id.clone()));
            }
            None => left.push(copy),
        }
    }
    for copy in left {
        let free = looks
            .iter()
            .filter(|look| !look.is_copy() && !taken.contains(look.id.as_str()))
            .find(|parent| copy.may_belong_to(parent));
        if let Some(parent) = free {
            taken.insert(&parent.id);
            sorted.unknown.push(copy.id.clone());
        }
    }
    sorted
}

#[cfg(test)]
pub mod tests {
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    use super::*;

    /// A plain JPEG with a bright square whose place depends on `seed`.
    pub fn jpeg(seed: u32, side: u32) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(side, side, |x, y| {
            let (x, y) = (x * 8 / side, y * 8 / side);
            if (x, y) == (seed % 8, seed / 8 % 8) || x == seed % 8 {
                image::Rgb([250, 250, 250])
            } else {
                image::Rgb([20, 30, 40])
            }
        });
        let mut out = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .unwrap();
        out.into_inner()
    }

    pub fn photo(paired: Paired, size: (u32, u32), thumb: Option<Vec<u8>>) -> wa::Message {
        let mut context = wa::ContextInfo::default();
        context.paired_media_type = Some(paired);
        let mut image = wa::message::ImageMessage::default();
        image.mimetype = Some("image/jpeg".to_owned());
        image.width = Some(size.0);
        image.height = Some(size.1);
        image.jpeg_thumbnail = thumb;
        image.context_info = MessageField::some(context);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        message
    }

    /// A copy as it arrives: wrapped, and tied to its message.
    pub fn tied(copy: wa::Message, tie: Tie, parent: &str) -> wa::Message {
        let mut key = wa::MessageKey::default();
        key.id = Some(parent.to_owned());
        let mut association = wa::MessageAssociation::default();
        association.association_type = Some(tie);
        association.parent_message_key = MessageField::some(key);
        let mut context = wa::MessageContextInfo::default();
        context.message_association = MessageField::some(association);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(copy);
        let mut message = wa::Message::default();
        message.associated_child_message = MessageField::some(wrapper);
        message.message_context_info = MessageField::some(context);
        message
    }

    fn look(id: &str, ts: i64, paired: Paired, thumb: Option<u32>) -> Look {
        let message = photo(paired, (900, 1200), thumb.map(|seed| jpeg(seed, 48)));
        Look::of(id, ts, &message, || None).unwrap()
    }

    #[test]
    fn a_copy_names_its_message() {
        let copy = photo(Paired::HD_IMAGE_CHILD, (3000, 4000), None);
        assert_eq!(
            of(&tied(copy.clone(), Tie::HD_IMAGE_DUAL_UPLOAD, "A")),
            Some(CopyOf {
                kind: Kind::HdPhoto,
                parent: Some("A".to_owned())
            })
        );
        assert_eq!(
            of(&copy),
            Some(CopyOf {
                kind: Kind::HdPhoto,
                parent: None
            }),
            "marked, but not tied"
        );
        let sd = photo(Paired::SD_IMAGE_PARENT, (900, 1200), None);
        assert_eq!(of(&sd), None);
        assert_eq!(
            of(&tied(sd, Tie::MEDIA_ALBUM, "ALBUM")),
            None,
            "a photo of an album is a photo"
        );
        assert_eq!(of(&wa::Message::text("hola")), None);
        assert_eq!(
            of(&tied(copy, Tie::MEDIA_ALBUM, "ALBUM")).unwrap().parent,
            None,
            "an album is not what an HD copy belongs to"
        );
    }

    #[test]
    fn copies_go_to_the_photo_they_look_like() {
        let (sd, hd) = (Paired::SD_IMAGE_PARENT, Paired::HD_IMAGE_CHILD);
        let looks = [
            look("A", 100, sd, Some(1)),
            look("B", 101, sd, Some(5)),
            look("b", 103, hd, Some(5)),
            look("a", 104, hd, Some(1)),
        ];
        let mut sorted = sort(&looks);
        sorted.matched.sort();
        assert_eq!(
            sorted.matched,
            [("a".into(), "A".into()), ("b".into(), "B".into())]
        );
        assert!(sorted.unknown.is_empty());
    }

    #[test]
    fn without_a_picture_only_a_sure_match_counts() {
        let (sd, hd) = (Paired::SD_IMAGE_PARENT, Paired::HD_IMAGE_CHILD);
        let alone = sort(&[look("A", 100, sd, None), look("a", 101, hd, None)]);
        assert_eq!(alone.matched, [("a".to_owned(), "A".to_owned())]);
        // Two photos at once: both copies go, and neither is put on the wrong one.
        let two = sort(&[
            look("A", 100, sd, None),
            look("B", 100, sd, None),
            look("a", 101, hd, None),
            look("b", 102, hd, None),
        ]);
        assert!(two.matched.is_empty());
        assert_eq!(two.unknown, ["a", "b"]);
        // More copies than messages: the ones left over are all there is of their photo.
        let more = sort(&[
            look("A", 100, sd, None),
            look("a", 101, hd, None),
            look("x", 102, hd, None),
        ]);
        assert_eq!(more.matched, [("a".to_owned(), "A".to_owned())]);
        assert!(more.unknown.is_empty(), "x stays a message");
        let late = sort(&[look("A", 100, sd, None), look("a", 5_000, hd, None)]);
        assert_eq!(late, Sorted::default());
    }
}
