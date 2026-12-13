// The few whisper.cpp calls Chigosapp makes, behind a plain C interface (see whisper.rs).
//
// whisper's parameter structs are passed by value and change between releases, so they are
// filled in here, where the header that defines them is compiled; Rust only sees pointers, ints
// and strings. No C++ exception crosses into Rust.

#include <whisper.h>

#include <cstddef>

extern "C" {

typedef void (*chigo_progress_fn)(int percent, void *user);
typedef bool (*chigo_abort_fn)(void *user);

static void chigo_quiet_log(enum ggml_log_level level, const char *text, void *user) {
    (void)level;
    (void)text;
    (void)user;
}

// whisper.cpp logs to stderr by default; the app keeps its own log, never with what was said.
void chigo_whisper_quiet(void) {
    whisper_log_set(chigo_quiet_log, nullptr);
}

// Loads a ggml model from memory (the file mapped by the caller), on the processor only. The
// buffer is read during the call and not kept.
struct whisper_context *chigo_whisper_load(const void *data, size_t size) {
    try {
        struct whisper_context_params params = whisper_context_default_params();
        params.use_gpu = false;
        return whisper_init_from_buffer_with_params(const_cast<void *>(data), size, params);
    } catch (...) {
        return nullptr;
    }
}

struct chigo_progress {
    chigo_progress_fn progress;
    void *user;
};

static void chigo_on_progress(struct whisper_context *ctx, struct whisper_state *state, int percent,
                              void *user) {
    (void)ctx;
    (void)state;
    const struct chigo_progress *bridge = static_cast<const struct chigo_progress *>(user);
    if (bridge != nullptr && bridge->progress != nullptr) {
        bridge->progress(percent, bridge->user);
    }
}

// Transcribes 16 kHz mono samples. `language` is a code ("es") or "auto" to detect it. Returns 0
// when it worked; `abort` returning true stops it early (with an error).
int chigo_whisper_run(struct whisper_context *ctx, const float *samples, int count, int threads,
                      const char *language, int beam_size, chigo_progress_fn progress,
                      chigo_abort_fn abort, void *user) {
    try {
        enum whisper_sampling_strategy strategy =
            beam_size > 1 ? WHISPER_SAMPLING_BEAM_SEARCH : WHISPER_SAMPLING_GREEDY;
        struct whisper_full_params params = whisper_full_default_params(strategy);
        if (beam_size > 1) {
            params.beam_search.beam_size = beam_size;
        }
        params.n_threads = threads;
        params.language = language;
        params.detect_language = false;
        params.translate = false;
        params.no_context = true;
        params.no_timestamps = true;
        params.single_segment = false;
        params.print_special = false;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_timestamps = false;
        params.suppress_blank = true;
        params.suppress_nst = true;
        struct chigo_progress bridge = {progress, user};
        params.progress_callback = chigo_on_progress;
        params.progress_callback_user_data = &bridge;
        params.abort_callback = abort;
        params.abort_callback_user_data = user;
        return whisper_full(ctx, params, samples, count);
    } catch (...) {
        return -100;
    }
}

int chigo_whisper_segments(struct whisper_context *ctx) {
    return whisper_full_n_segments(ctx);
}

const char *chigo_whisper_segment_text(struct whisper_context *ctx, int segment) {
    return whisper_full_get_segment_text(ctx, segment);
}

// The language the last run detected (or was given), as a code like "es"; null when unknown.
const char *chigo_whisper_language(struct whisper_context *ctx) {
    int id = whisper_full_lang_id(ctx);
    return id < 0 ? nullptr : whisper_lang_str(id);
}

void chigo_whisper_free(struct whisper_context *ctx) {
    whisper_free(ctx);
}

}  // extern "C"
