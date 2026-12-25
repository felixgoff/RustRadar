// Puts the shared SwiftUI interface (platform/apple) over the map in the Mac app's window, which the map
// fills up to its top edge. Built and linked by crates/app/build.rs.

import AppKit
import Combine
import SwiftUI

@_cdecl("rustradar_native_attach")
func rustradarNativeAttach(_ view: UnsafeMutableRawPointer?, _ send: @escaping Send) -> Bool {
    // before macOS 13 the interface Rust draws stays
    guard #available(macOS 13.0, *), let view else { return false }
    let map = Unmanaged<NSView>.fromOpaque(view).takeUnretainedValue()
    Model.shared.sendToRust = send
    MainActor.assumeIsolated { Host.shared.start(over: map) }
    return true
}

@_cdecl("rustradar_native_update")
func rustradarNativeUpdate(_ json: UnsafePointer<CChar>) {
    guard #available(macOS 13.0, *) else { return }
    Model.shared.take(json)
}

@_cdecl("rustradar_native_active")
@MainActor
func rustradarNativeActive() -> Bool {
    NSApp.isActive
}

@available(macOS 13.0, *)
@MainActor
final class Host {
    static let shared = Host()
    private(set) weak var window: NSWindow?
    private var watching: [AnyCancellable] = []

    func start(over map: NSView) {
        let shield = Shield(NSHostingView(rootView: ThemeView(model: Model.shared)))
        shield.frame = map.bounds
        shield.autoresizingMask = [.width, .height]
        map.addSubview(shield)
        // over the map's own layer, which is not a view's
        shield.layer?.zPosition = 1

        guard let window = map.window else { return }
        self.window = window
        let size = map.frame.size
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.appearance = NSAppearance(named: .darkAqua)
        // the title bar's height went to the map
        if !window.isZoomed { window.setContentSize(size) }
        for name in [NSWindow.didResizeNotification, NSWindow.didExitFullScreenNotification, NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            NotificationCenter.default.publisher(for: name, object: window).sink { [weak self] _ in self?.placeLights() }.store(in: &watching)
        }
        Model.shared.$document.map { $0?.layout.lights }.removeDuplicates().receive(on: RunLoop.main).sink { [weak self] _ in self?.placeLights() }.store(in: &watching)
    }

    /// Moves the window's three buttons to where the theme has them. AppKit puts them back whenever it lays its title bar out.
    private func placeLights() {
        guard let window, !window.styleMask.contains(.fullScreen), let at = Model.shared.document?.layout.lights, at.count == 2 else { return }
        let buttons = [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].compactMap(window.standardWindowButton)
        guard let bar = buttons.first?.superview, let holder = bar.superview, let button = buttons.first?.frame.size else { return }
        let height = at[1] * 2 + 12
        holder.frame = NSRect(x: 0, y: window.frame.height - height, width: window.frame.width, height: height)
        bar.frame = holder.bounds
        for (n, light) in buttons.enumerated() {
            // each is drawn 12 px wide in the middle of its button
            light.setFrameOrigin(NSPoint(x: at[0] + CGFloat(n) * 20 + 6 - button.width / 2, y: (height - button.height) / 2))
        }
    }
}

/// The system's translucent sidebar, blended with the map behind it.
@available(macOS 13.0, *)
struct Backdrop: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .hudWindow
        view.blendingMode = .withinWindow
        view.state = .active
        return view
    }

    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

/// Holds the interface and keeps the mouse on its panels from the map: AppKit passes an event no
/// control takes on to the view under it, which is the map's. Between the panels the map has it.
@available(macOS 13.0, *)
private final class Shield: NSView {
    private var covered = false

    init<Content: View>(_ content: NSHostingView<Content>) {
        super.init(frame: .zero)
        wantsLayer = true
        // its content must not size the window, nor keep clear of the title bar
        content.sizingOptions = []
        if #available(macOS 13.3, *) { content.safeAreaRegions = [] }
        content.autoresizingMask = [.width, .height]
        addSubview(content)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }

    override func hitTest(_ point: NSPoint) -> NSView? {
        let at = superview.map { convert(point, from: $0) } ?? point
        return Model.shared.covers(at) ? super.hitTest(point) ?? self : nil
    }

    private func moved(_ event: NSEvent, inside: Bool = true) {
        let now = inside && Model.shared.covers(convert(event.locationInWindow, from: nil))
        if now != covered {
            covered = now
            Model.shared.send("covered", nil, ["on": now])
        }
    }

    override func mouseMoved(with event: NSEvent) { moved(event) }
    override func mouseEntered(with event: NSEvent) { moved(event) }
    override func mouseExited(with event: NSEvent) { moved(event, inside: false) }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {}
    override func mouseDragged(with event: NSEvent) {}
    override func rightMouseDown(with event: NSEvent) {}
    override func rightMouseUp(with event: NSEvent) {}
    override func rightMouseDragged(with event: NSEvent) {}
    override func otherMouseDown(with event: NSEvent) {}
    override func otherMouseUp(with event: NSEvent) {}
    override func scrollWheel(with event: NSEvent) {}
    override func magnify(with event: NSEvent) {}
    override func rotate(with event: NSEvent) {}
}
