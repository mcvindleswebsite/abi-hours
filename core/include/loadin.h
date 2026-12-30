#pragma once

/// Called with progress, as JSON, from any thread.
typedef void (*loadin_report)(void *_Nullable context, const char *_Nonnull json);

/// Runs a request (JSON, see src/ffi.rs) and returns its answer: {"ok": …} or
/// {"error": {"kind": …, "message": …}}. Blocks until it's done, so never call it on the main
/// thread. Free the answer with loadin_free.
char *_Nonnull loadin_run(const char *_Nonnull request, loadin_report _Nullable report, void *_Nullable context);

/// Stops the request that's running, if it can be stopped.
void loadin_cancel(void);

void loadin_free(char *_Nullable text);
