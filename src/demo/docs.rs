//! Documents for the viewer's demo scenes, written at run time into the demo's temporary folder:
//! a small PDF made by hand (no library), a text file and a file only the card can show.

use crate::app::{App, Media};
use crate::model::Body;

/// The document messages of the docs chat, by name.
pub const ROADMAP: &str = "Roadmap Q1.pdf";
pub const NOTES: &str = "notas-daily.md";
pub const BUDGET: &str = "Presupuesto 2027.xlsx";
/// A recording sent as a file: it plays in the viewer.
pub const RECORDING: &str = "Reunión con el cliente.wav";
/// A PDF sent without its first page drawn: the docs list draws it once it is downloaded.
pub const REPORT: &str = "Informe anual 2025.pdf";

/// `--demo-chat shared-docs`: the report as if downloaded, so the docs list draws its first
/// page from the file.
pub fn download_report(app: &mut App) {
    let dir = std::env::temp_dir()
        .join("chigosapp-demo")
        .join("shared-docs");
    let path = dir.join(REPORT);
    if std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&path, roadmap_pdf()))
        .is_err()
    {
        return;
    }
    let found = app
        .db
        .messages(crate::demo::TRABAJO, None, crate::app::PAGE)
        .ok()
        .and_then(|messages| {
            messages
                .into_iter()
                .find(|m| matches!(&m.body, Body::Document { name, .. } if name == REPORT))
        });
    if let Some(message) = found {
        app.media
            .insert((message.chat, message.id), Media::Ready(path));
    }
}

/// `--demo-chat pdf | pdf-broken | textfile | audiofile | file`: that document of the docs chat
/// downloaded and open in the viewer (`pdf-broken` swaps the PDF for a damaged one).
pub fn open(app: &mut App, scene: &str) {
    let (name, bytes) = match scene {
        "pdf" => (ROADMAP, roadmap_pdf()),
        "pdf-broken" => (ROADMAP, b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog".to_vec()),
        "textfile" => (NOTES, NOTES_TEXT.as_bytes().to_vec()),
        "audiofile" => (RECORDING, recording_wav()),
        _ => (BUDGET, b"PK\x03\x04 not a real workbook".to_vec()),
    };
    let dir = std::env::temp_dir().join("chigosapp-demo").join(scene);
    let path = dir.join(name);
    if std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&path, bytes))
        .is_err()
    {
        return;
    }
    let found = app
        .messages
        .iter()
        .find(|m| matches!(&m.body, Body::Document { name: n, .. } if n == name));
    if let Some(message) = found {
        let key = (message.chat.clone(), message.id.clone());
        app.media.insert(key.clone(), Media::Ready(path));
        app.viewer = Some(key);
    }
}

/// Six seconds of a soft chord as a 16-bit mono WAV file.
fn recording_wav() -> Vec<u8> {
    const RATE: u32 = 16_000;
    let samples: Vec<i16> = (0..RATE * 6)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let chord = [220.0, 277.2, 329.6]
                .iter()
                .map(|f: &f32| (t * f * std::f32::consts::TAU).sin())
                .sum::<f32>();
            // Swells once a second, like someone talking.
            let swell = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
            (chord * swell * 2_500.0) as i16
        })
        .collect();
    let data = (samples.len() * 2) as u32;
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// A fresh copy of the demo PDF for one test (tests run side by side: each gets its own file).
/// Only the tests of Windows' PDF pages use it.
#[cfg(all(test, windows))]
pub fn roadmap_file() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join("chigosapp-test-docview");
    let _ = std::fs::create_dir_all(&dir);
    let copy = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("roadmap-{}-{copy}.pdf", std::process::id()));
    let _ = std::fs::write(&path, roadmap_pdf());
    path
}

const NOTES_TEXT: &str = "# Daily del equipo de producto

Fecha: martes
Presentes: Juan, Nico, Leo, Sofi

## Ayer
- Juan terminó el visor de documentos: PDF, texto y una tarjeta para el resto.
- Nico midió el inicio en frío: 1,4 s en la notebook vieja, 0,6 s en la nueva.
- Leo dejó listo el flujo de pagos con QR en el entorno de pruebas.

## Hoy
- Sofi migra las notificaciones al servicio nuevo.
- Revisar el roadmap del Q1 (está en el grupo, Roadmap Q1.pdf).
- Leo arma el presupuesto 2027 con los números de diciembre.

## Bloqueos
- Ninguno por ahora. Si aparece algo, avisen por el grupo.

## Métricas
| Métrica              | Meta    | Hoy     |
|----------------------|---------|---------|
| Inicio en frío       | < 1 s   | 0,6 s   |
| Errores por sesión   | < 0,1   | 0,04    |
| Pagos con QR (beta)  | 500     | 212     |

## Config de la beta
```toml
[pagos]
qr = true
limite_diario = 250000
moneda = \"ARS\"
reintentos = 3
```

> Próxima daily: miércoles 10:00. Traigan las dudas del roadmap.
";

/// A content stream for one page, in PDF points (1/72 inch) from the bottom left.
#[derive(Default)]
struct Page {
    ops: Vec<u8>,
}

impl Page {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [f32; 3]) {
        let [r, g, b] = color;
        self.ops
            .extend(format!("{r} {g} {b} rg {x} {y} {w} {h} re f\n").as_bytes());
    }

    fn line(&mut self, from: [f32; 2], to: [f32; 2], color: [f32; 3]) {
        let [r, g, b] = color;
        let ([x1, y1], [x2, y2]) = (from, to);
        self.ops
            .extend(format!("{r} {g} {b} RG 0.8 w {x1} {y1} m {x2} {y2} l S\n").as_bytes());
    }

    /// Text in Helvetica (`bold`: Helvetica-Bold), Windows-1252 encoded.
    fn text(&mut self, x: f32, y: f32, size: f32, bold: bool, color: [f32; 3], text: &str) {
        let [r, g, b] = color;
        let font = if bold { "F2" } else { "F1" };
        self.ops
            .extend(format!("BT /{font} {size} Tf {r} {g} {b} rg {x} {y} Td (").as_bytes());
        for c in text.chars() {
            let byte = match c {
                '(' | ')' | '\\' => {
                    self.ops.push(b'\\');
                    c as u8
                }
                '•' => 0x95,
                '–' => 0x96,
                '—' => 0x97,
                c if (c as u32) < 0x100 => c as u8,
                _ => b'?',
            };
            self.ops.push(byte);
        }
        self.ops.extend(b") Tj ET\n");
    }
}

const INK: [f32; 3] = [0.13, 0.15, 0.18];
const GREY: [f32; 3] = [0.45, 0.48, 0.52];
const TEAL: [f32; 3] = [0.05, 0.36, 0.33];
const MINT: [f32; 3] = [0.24, 0.84, 0.62];
const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
/// A4 in points.
const WIDTH: f32 = 595.0;
const HEIGHT: f32 = 842.0;

/// The demo's "Roadmap Q1.pdf": three A4 pages with text, bars and a table.
pub fn roadmap_pdf() -> Vec<u8> {
    let pages = [cover_page(), schedule_page(), risks_page()];
    let count = pages.len();
    let footers = pages.into_iter().enumerate().map(|(i, mut page)| {
        page.line([48.0, 60.0], [WIDTH - 48.0, 60.0], [0.85, 0.87, 0.89]);
        page.text(
            48.0,
            42.0,
            9.0,
            false,
            GREY,
            &format!(
                "Equipo de producto · Confidencial · Página {} de {count}",
                i + 1
            ),
        );
        page
    });
    write_pdf(footers.collect())
}

fn cover_page() -> Page {
    let mut page = Page::default();
    page.rect(0.0, HEIGHT - 150.0, WIDTH, 150.0, TEAL);
    page.rect(48.0, HEIGHT - 128.0, 46.0, 6.0, MINT);
    page.text(48.0, HEIGHT - 84.0, 30.0, true, WHITE, "Roadmap Q1 2027");
    page.text(
        48.0,
        HEIGHT - 110.0,
        12.0,
        false,
        [0.80, 0.93, 0.90],
        "Equipo de producto — versión 3, revisada en la daily",
    );
    page.text(
        48.0,
        HEIGHT - 200.0,
        15.0,
        true,
        INK,
        "Objetivos del trimestre",
    );
    let goals = [
        "Lanzar pagos con QR en la app para todos los usuarios (Leo).",
        "Bajar el inicio en frío a menos de 1 segundo (Nico).",
        "Ver documentos dentro del chat: PDF, texto y más (Juan).",
        "Migrar las notificaciones al servicio nuevo (Sofi).",
    ];
    for (i, goal) in goals.iter().enumerate() {
        let y = HEIGHT - 230.0 - i as f32 * 24.0;
        page.rect(52.0, y + 2.0, 5.0, 5.0, TEAL);
        page.text(66.0, y, 11.5, false, INK, goal);
    }
    page.text(48.0, HEIGHT - 360.0, 15.0, true, INK, "Avance por equipo");
    let teams = [
        ("Pagos", 0.72, [0.16, 0.55, 0.85]),
        ("Rendimiento", 0.55, [0.95, 0.62, 0.25]),
        ("Documentos", 0.90, MINT),
        ("Notificaciones", 0.35, [0.82, 0.36, 0.52]),
    ];
    for (i, (team, done, color)) in teams.iter().enumerate() {
        let y = HEIGHT - 400.0 - i as f32 * 38.0;
        page.text(48.0, y + 5.0, 11.0, false, INK, team);
        page.rect(150.0, y, 330.0, 18.0, [0.92, 0.93, 0.94]);
        page.rect(150.0, y, 330.0 * done, 18.0, *color);
        page.text(
            490.0,
            y + 5.0,
            11.0,
            true,
            INK,
            &format!("{:.0} %", done * 100.0),
        );
    }
    page.text(48.0, HEIGHT - 580.0, 15.0, true, INK, "Notas");
    let notes = [
        "El visor de documentos usa el renderizador de Windows: no hace falta instalar nada.",
        "Las metas de rendimiento se miden en la notebook más vieja del equipo.",
        "La beta de pagos con QR sigue cerrada hasta la revisión de seguridad.",
    ];
    for (i, note) in notes.iter().enumerate() {
        page.text(
            48.0,
            HEIGHT - 606.0 - i as f32 * 18.0,
            11.0,
            false,
            GREY,
            note,
        );
    }
    page
}

fn schedule_page() -> Page {
    let mut page = Page::default();
    page.text(48.0, HEIGHT - 80.0, 22.0, true, INK, "Cronograma");
    page.text(
        48.0,
        HEIGHT - 102.0,
        11.0,
        false,
        GREY,
        "Semanas de enero a marzo; cada barra es una entrega.",
    );
    let left = 200.0;
    let column = (WIDTH - 48.0 - left) / 3.0;
    for (i, month) in ["Enero", "Febrero", "Marzo"].iter().enumerate() {
        let x = left + i as f32 * column;
        page.text(x + 8.0, HEIGHT - 140.0, 11.0, true, INK, month);
        page.line([x, HEIGHT - 150.0], [x, HEIGHT - 470.0], [0.85, 0.87, 0.89]);
    }
    let rows = [
        ("Pagos con QR", 0.0, 1.4, [0.16, 0.55, 0.85]),
        ("Inicio en frío", 0.3, 1.6, [0.95, 0.62, 0.25]),
        ("Visor de documentos", 0.1, 1.0, MINT),
        ("Notificaciones", 1.0, 2.6, [0.82, 0.36, 0.52]),
        ("Beta abierta", 2.2, 3.0, TEAL),
        ("Revisión de seguridad", 1.8, 2.4, [0.55, 0.42, 0.85]),
    ];
    for (i, (task, from, to, color)) in rows.iter().enumerate() {
        let y = HEIGHT - 185.0 - i as f32 * 48.0;
        page.text(48.0, y + 6.0, 11.0, false, INK, task);
        page.rect(left + from * column, y, (to - from) * column, 20.0, *color);
    }
    page
}

fn risks_page() -> Page {
    let mut page = Page::default();
    page.text(48.0, HEIGHT - 80.0, 22.0, true, INK, "Riesgos");
    let header = HEIGHT - 130.0;
    page.rect(48.0, header - 8.0, WIDTH - 96.0, 26.0, [0.93, 0.95, 0.96]);
    for (x, title) in [(56.0, "Riesgo"), (330.0, "Impacto"), (430.0, "Dueño")] {
        page.text(x, header, 11.0, true, INK, title);
    }
    let risks = [
        ("La revisión de seguridad se atrasa", "Alto", "Leo"),
        ("Equipos viejos no llegan a la meta", "Medio", "Nico"),
        ("Proveedor de notificaciones cambia su API", "Medio", "Sofi"),
        ("Archivos raros en el visor", "Bajo", "Juan"),
    ];
    for (i, (risk, impact, owner)) in risks.iter().enumerate() {
        let y = header - 34.0 - i as f32 * 30.0;
        page.text(56.0, y, 11.0, false, INK, risk);
        page.text(330.0, y, 11.0, false, INK, impact);
        page.text(430.0, y, 11.0, false, INK, owner);
        page.line(
            [48.0, y - 10.0],
            [WIDTH - 48.0, y - 10.0],
            [0.88, 0.9, 0.92],
        );
    }
    page
}

/// A PDF with `pages` on A4 and the two standard Helvetica fonts. Every object's byte offset
/// goes in the cross-reference table, as readers expect.
fn write_pdf(pages: Vec<Page>) -> Vec<u8> {
    let count = pages.len();
    // Objects: 1 catalog, 2 page tree, 3 and 4 fonts, then a page and its content per page.
    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", 5 + i * 2)).collect();
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {count} >>",
            kids.join(" ")
        )
        .into_bytes(),
    );
    for font in ["Helvetica", "Helvetica-Bold"] {
        objects.push(
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{font} /Encoding /WinAnsiEncoding >>"
            )
            .into_bytes(),
        );
    }
    for (i, page) in pages.into_iter().enumerate() {
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {WIDTH} {HEIGHT}] \
                 /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>",
                6 + i * 2
            )
            .into_bytes(),
        );
        let mut stream = format!("<< /Length {} >>\nstream\n", page.ops.len()).into_bytes();
        stream.extend(page.ops);
        stream.extend(b"\nendstream");
        objects.push(stream);
    }
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[cfg(test)]
mod tests {
    use crate::demo::docs::roadmap_pdf;

    #[test]
    fn the_demo_pdf_is_well_formed() {
        let pdf = roadmap_pdf();
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 3"));
        // Every cross-reference entry points at its object.
        let xref = text.find("\nxref\n").expect("xref") + 1;
        let entries: Vec<usize> = text[xref..]
            .lines()
            .skip(3)
            .take_while(|line| line.ends_with(" n "))
            .map(|line| line[..10].parse().expect("offset"))
            .collect();
        assert_eq!(entries.len(), 10);
        for (i, offset) in entries.iter().enumerate() {
            let expected = format!("{} 0 obj", i + 1);
            assert_eq!(&pdf[*offset..*offset + expected.len()], expected.as_bytes());
        }
    }
}
