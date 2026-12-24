// The app's entry point (doc 07 §13.5). Everything else is Rust: rustradar_ios_main, in
// librustradar_app.a (crates/app/src/lib.rs), runs winit's event loop, which starts UIKit
// (UIApplicationMain) on this, the main thread, and never returns.

#include <stdbool.h>

extern void rustradar_ios_main(void);

// The native interface (Host.swift), handed to Rust before it starts (crates/app/src/native.rs).
typedef void (*rustradar_send)(const char *json);
extern bool rustradar_native_attach(void *view, rustradar_send send);
extern void rustradar_native_update(const char *json);
extern void rustradar_native_register(bool (*attach)(void *, rustradar_send), void (*update)(const char *));

int main(int argc, char *argv[]) {
    (void)argc;
    (void)argv;
    rustradar_native_register(rustradar_native_attach, rustradar_native_update);
    rustradar_ios_main();
    return 0;
}
