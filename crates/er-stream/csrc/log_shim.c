/* Formats moonlight-common-c's printf-style log messages.
 *
 * The library logs through a variadic callback, and Rust cannot forward a C
 * variadic list to vsnprintf on stable. This shim formats the message here and
 * hands a plain string to the Rust sink.
 */
#include <stdarg.h>
#include <stdio.h>

typedef void (*er_log_sink_t)(const char *);

static er_log_sink_t er_sink = 0;

void er_set_log_sink(er_log_sink_t sink) {
    er_sink = sink;
}

void er_log_impl(const char *fmt, ...) {
    char buf[2048];
    va_list ap;
    if (!fmt) {
        return;
    }
    va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    if (er_sink) {
        er_sink(buf);
    }
}
