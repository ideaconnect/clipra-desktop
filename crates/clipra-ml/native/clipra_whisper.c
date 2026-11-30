// Clipra's bridge to whisper.cpp (ADR 0005): the calls that take whisper.cpp's parameter structs
// by value, so the Rust FFI (src/whisper/ffi.rs) never mirrors their layout, which changes
// between releases. Everything else Rust calls in whisper.h directly. As on mobile
// (ml/whisper/src/main/cpp/whisper_jni.cpp): greedy decoding, token timestamps, no context
// carried between calls, nothing printed.
#include <stdbool.h>
#include <stddef.h>

#include "whisper.h"

// Loads a model through `loader`; `dtw_aheads` is a whisper_alignment_heads_preset for DTW
// timestamps, or -1 for none.
struct whisper_context *clipra_whisper_load(struct whisper_model_loader *loader, bool use_gpu,
                                            int gpu_device, int dtw_aheads) {
    struct whisper_context_params params = whisper_context_default_params();
    params.use_gpu = use_gpu;
    params.gpu_device = gpu_device;
    if (dtw_aheads >= 0) {
        // DTW timestamps need attention weights, which flash attention doesn't keep.
        params.dtw_token_timestamps = true;
        params.dtw_aheads_preset = (enum whisper_alignment_heads_preset) dtw_aheads;
        params.flash_attn = false;
    }
    return whisper_init_with_params(loader, params);
}

struct abort_check {
    ggml_abort_callback abort;
    void *data;
};

// Stops before each encoder run too, which on the GPU is most of the work.
static bool encoder_begin(struct whisper_context *ctx, struct whisper_state *state, void *data) {
    (void) ctx;
    (void) state;
    const struct abort_check *check = data;
    return !(check->abort != NULL && check->abort(check->data));
}

// Transcribes `count` samples in `language` ("auto" detects it); `translate` gives English.
// Returns 0 when done and whisper.cpp's code on failure.
int clipra_whisper_full(struct whisper_context *ctx, const float *samples, int count,
                        const char *language, bool translate, int threads,
                        whisper_progress_callback progress, void *progress_data,
                        ggml_abort_callback abort, void *abort_data) {
    struct whisper_full_params params = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    params.language = language;
    params.detect_language = false;
    params.n_threads = threads;
    params.translate = translate;
    params.token_timestamps = true;
    params.no_context = true;
    params.print_progress = false;
    params.print_realtime = false;
    params.print_special = false;
    params.print_timestamps = false;
    params.progress_callback = progress;
    params.progress_callback_user_data = progress_data;
    params.abort_callback = abort;
    params.abort_callback_user_data = abort_data;
    struct abort_check check = {abort, abort_data};
    params.encoder_begin_callback = encoder_begin;
    params.encoder_begin_callback_user_data = &check;
    return whisper_full(ctx, params, samples, count);
}

// The sizes of the structs Rust mirrors, checked at load.
size_t clipra_whisper_token_data_size(void) {
    return sizeof(whisper_token_data);
}

size_t clipra_whisper_loader_size(void) {
    return sizeof(struct whisper_model_loader);
}
