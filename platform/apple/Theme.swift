// A theme on screen (crates/core/src/theme.rs, docs/THEMES.md): its panels where the Rust side put
// them, in its colours. What is in them is in Pieces.swift. Shared by the iPhone and the Mac app.

import SwiftUI

/// `#rrggbbaa`.
struct Tint: Decodable {
    var red, green, blue, alpha: Double

    init(from decoder: Decoder) throws {
        let n = UInt32(try decoder.singleValueContainer().decode(String.self).dropFirst(), radix: 16) ?? 0x808080ff
        (red, green, blue, alpha) = (Double(n >> 24) / 255, Double(n >> 16 & 255) / 255, Double(n >> 8 & 255) / 255, Double(n & 255) / 255)
    }

    var color: Color { Color(red: red, green: green, blue: blue).opacity(alpha) }
}

struct Look: Decodable {
    var accent, onAccent, panel, border, fill, text, muted, good, warn, bad, page, chip: Tint
    var radius, control, tile, textSize, small, button, field: CGFloat
    var blur, filled: Bool

    func tone(_ tone: String?) -> Color {
        switch tone {
        case "good": return good.color
        case "warn": return warn.color
        case "bad": return bad.color
        default: return muted.color
        }
    }
}

struct Place: Decodable {
    var left, right, top, bottom, width, height: CGFloat?
    var centre: Bool
    var beside: String?
}

struct Free: Decodable {
    var left, right, top, bottom: CGFloat
}

struct Piece: Decodable {
    var piece, style: String
    var items: [Piece]?
    var width, height, size, gap: CGFloat?
    var most: Int?
    var grow, bare, bleed: Bool
}

struct Panel: Decodable, Identifiable {
    var id: String
    var at: Place
    var pieces: [Piece]
    /// Top and bottom, left and right.
    var padding: [CGFloat]
    var gap: CGFloat
    var radius: CGFloat?
    var fill: Tint?
    var bare: Bool
    var edge: String?
    var peek: CGFloat?
}

struct Arrangement: Decodable {
    var map: Free
    var window: Place?
    var lights: [CGFloat]?
    var panels: [Panel]
}

/// What every piece is drawn from.
@available(iOS 16.0, macOS 13.0, *)
struct Stage {
    let model: Model
    let document: Document
    var look: Look { document.look }
    var detail: Detail? { document.detail }
}

/// A size of the theme's, larger where the phone's text is set larger.
func scaled(_ size: CGFloat) -> CGFloat {
    #if os(iOS)
    size * min(max(UIFontMetrics.default.scaledValue(for: 100) / 100, 1), 1.35)
    #else
    size
    #endif
}

@available(iOS 16.0, macOS 13.0, *)
extension View {
    /// Text of a theme's `size`, each line as high as the themes were drawn with.
    func text(_ size: CGFloat, _ weight: Font.Weight = .regular, height: CGFloat = 1.35) -> some View {
        font(.system(size: scaled(size), weight: weight)).frame(minHeight: scaled(size) * height)
    }

    /// Tells the window which part of the map this covers, by `id`.
    func covering(_ id: String, _ model: Model) -> some View {
        background(GeometryReader { space in
            let frame = space.frame(in: .global)
            Color.clear
                .onAppear { model.covered[id] = frame }
                .onChange(of: frame) { model.covered[id] = $0 }
                .onDisappear { model.covered[id] = nil }
        })
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct ThemeView: View {
    @ObservedObject var model: Model

    var body: some View {
        GeometryReader { space in
            let edges = space.safeAreaInsets
            let size = CGSize(width: space.size.width + edges.leading + edges.trailing, height: space.size.height + edges.top + edges.bottom)
            ZStack(alignment: .topLeading) {
                Color.clear
                if let document = model.document { panels(document, size, edges) }
            }
            .frame(width: size.width, height: size.height)
            .ignoresSafeArea()
        }
        .ignoresSafeArea(.keyboard)
        .preferredColorScheme(.dark)
        .sheet(isPresented: Binding(get: { sheetOpen }, set: { if !$0 { model.closeSheet() } })) { SheetView(model: model) }
    }

    @ViewBuilder private func panels(_ document: Document, _ size: CGSize, _ edges: EdgeInsets) -> some View {
        let stage = Stage(model: model, document: document)
        // a phone on its side: the panels in a column, the map beside them
        let beside = CGSize(width: size.width - document.dev, height: size.height)
        let room = CGSize(width: document.column ?? beside.width, height: size.height)
        let phone = document.column != nil || beside.width < 744
        // the themes were drawn under a phone's 47 px status bar, and with none in a window
        #if os(macOS)
        let shift: CGFloat = 0
        #else
        let shift = document.column != nil ? 0 : phone ? max(0, edges.top - 47) : edges.top
        #endif
        let hole = document.layout.window.map { box($0, room, shift) }
        if let hole {
            Surround(hole: hole, radius: document.look.radius == 0 ? 0 : 24)
                .fill(document.look.page.color, style: FillStyle(eoFill: true))
                .contentShape(Surround(hole: hole, radius: 0), eoFill: true)
                .onAppear { model.hole = hole }
                .onChange(of: hole) { model.hole = $0 }
                .onDisappear { model.hole = nil }
        }
        OverMapView(model: model, free: document.layout.map)
        Group {
            ForEach(document.layout.panels) { panel in
                if let side = panel.at.beside {
                    Callout(stage: stage, panel: panel, above: side == "above")
                } else {
                    PanelBox(stage: stage, panel: panel, room: room, shift: shift, keyboard: model.keyboard)
                }
            }
            notices(stage, shift: shift).frame(width: beside.width)
            #if os(macOS)
            SettingsPanel(model: model, look: document.look, open: model.settingsAt != nil, room: beside)
            #endif
        }
        .font(.system(size: scaled(document.look.textSize)))
        .foregroundStyle(document.look.text.color)
        .tint(document.look.accent.color)
        .animation(.easeOut(duration: 0.2), value: document.layout.panels.map(\.id))
    }

    /// Updates and what went wrong, over everything.
    private func notices(_ stage: Stage, shift: CGFloat) -> some View {
        let listed = stage.document.layout.panels.contains { $0.pieces.contains { $0.piece == "list" && $0.style != "chips" } }
        return VStack(spacing: 8) {
            ForEach(stage.document.notices) { NoticeView(model: model, notice: $0) }
            if !listed, let error = stage.document.error { Message(text: error, retry: { model.send("retryFeed") }).padding(12) }
        }
        .background(Backing(look: stage.look, radius: min(stage.look.radius, 20)))
        .frame(maxWidth: 420)
        .covering("notices", model)
        .padding(.horizontal, 14)
        .padding(.top, 66 + shift)
        .frame(maxWidth: .infinity)
    }

    private var sheetOpen: Bool {
        let page = model.document?.page
        #if os(macOS)
        return page != nil && page?.id != "filters"
        #else
        return page != nil || model.settingsAt != nil
        #endif
    }
}

/// Where `place` is in `room`, for one whose size is given.
private func box(_ place: Place, _ room: CGSize, _ shift: CGFloat) -> CGRect {
    let top = place.top.map { $0 + shift }
    let width = place.width ?? room.width - (place.left ?? 0) - (place.right ?? 0)
    let height = place.height ?? room.height - (top ?? 0) - (place.bottom ?? 0)
    return CGRect(
        x: place.left ?? room.width - (place.right ?? 0) - width, y: top ?? room.height - (place.bottom ?? 0) - height, width: width, height: height)
}

/// Everything but `hole`.
@available(iOS 16.0, macOS 13.0, *)
private struct Surround: Shape {
    let hole: CGRect
    let radius: CGFloat

    func path(in rect: CGRect) -> Path {
        var path = Path(rect)
        path.addRoundedRect(in: hole, cornerSize: CGSize(width: radius, height: radius))
        return path
    }
}

/// What a panel is drawn on: the map blurred, the theme's colour, a fine border and a shadow.
@available(iOS 16.0, macOS 13.0, *)
struct Backing: View {
    let look: Look
    let radius: CGFloat
    var fill: Tint?

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .circular)
        ZStack {
            // the shadow falls outside alone: the panel is see-through
            shape.fill(.black).shadow(color: .black.opacity(0.38), radius: 20, y: 14)
                .mask(GeometryReader { space in
                    let inner = CGRect(origin: .zero, size: space.size)
                    Surround(hole: inner, radius: min(radius, min(inner.width, inner.height) / 2))
                        .path(in: inner.insetBy(dx: -80, dy: -80)).fill(style: FillStyle(eoFill: true))
                })
            if look.blur { Backdrop().clipShape(shape) }
            shape.fill((fill ?? look.panel).color)
            shape.strokeBorder(look.border.color, lineWidth: 1)
        }
    }
}

#if os(macOS)
/// The settings, grown out of the button they were opened from. They stay there while another theme is tried.
@available(macOS 13.0, *)
private struct SettingsPanel: View {
    let model: Model
    let look: Look
    let open: Bool
    let room: CGSize
    @State private var watch: Any?
    @Environment(\.accessibilityReduceMotion) private var still

    var body: some View {
        let from = model.settingsFrom
        let height = min(560, room.height - 28)
        // over the button: from its left or right edge, down from its top or as low as there is room
        let to = CGRect(x: from.midX > room.width / 2 ? from.maxX - 360 : from.minX, y: max(min(14, from.minY), min(from.minY, room.height - 14 - height)), width: 360, height: height)
        ZStack(alignment: .topLeading) {
            if open {
                SettingsView(model: model)
                    .scrollContentBackground(.hidden)
                    .frame(width: to.width, height: to.height)
                    .covering("settings", model)
                    .accessibilityElement(children: .contain)
                    .accessibilityAddTraits(.isModal)
                    .accessibilityAction(.escape) { model.settingsAt = nil }
                    .onAppear { watch = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .keyDown], handler: closes) }
                    .onDisappear { watch.map(NSEvent.removeMonitor) }
                    .transition(still ? .modifier(active: Grown(look: look, from: to, to: to, done: 0), identity: Grown(look: look, from: to, to: to, done: 1))
                        : .modifier(active: Grown(look: look, from: from, to: to, done: 0), identity: Grown(look: look, from: from, to: to, done: 1)))
            }
        }
        .frame(width: room.width, height: room.height, alignment: .topLeading)
        .animation(still ? .easeOut(duration: 0.15) : .spring(response: 0.36, dampingFraction: 0.84), value: open)
    }

    /// Escape and a press beside the settings close them; the press goes on to what it was for.
    private func closes(_ event: NSEvent) -> NSEvent? {
        guard model.settingsAt != nil, let window = Host.shared.window, event.window === window, let view = window.contentView else { return event }
        if event.type == .keyDown {
            guard event.keyCode == 53 else { return event }
            model.settingsAt = nil
            return nil
        }
        let at = CGPoint(x: event.locationInWindow.x, y: view.bounds.height - event.locationInWindow.y)
        if model.covered["settings"]?.contains(at) == false { model.settingsAt = nil }
        return event
    }
}

/// A panel on its way from `from` (`done` 0) to `to` (1): it grows, and what is in it comes in once there is room.
@available(macOS 13.0, *)
private struct Grown: ViewModifier, Animatable {
    let look: Look
    let from, to: CGRect
    var done: CGFloat
    var animatableData: CGFloat {
        get { done }
        set { done = newValue }
    }

    func body(content: Content) -> some View {
        let between = { (a: CGFloat, b: CGFloat) in a + (b - a) * done }
        let now = CGRect(x: between(from.minX, to.minX), y: between(from.minY, to.minY), width: max(0, between(from.width, to.width)), height: max(0, between(from.height, to.height)))
        let radius = between(min(look.radius, min(from.width, from.height) / 2), look.radius == 0 ? look.tile : min(look.radius, 20))
        ZStack(alignment: .topLeading) {
            Backing(look: solid, radius: max(0, radius)).frame(width: now.width, height: now.height).offset(x: now.minX, y: now.minY).opacity(min(1, done * 5))
            content.offset(x: to.minX, y: to.minY).opacity(min(1, max(0, done * 2 - 0.8)))
                .mask(alignment: .topLeading) { RoundedRectangle(cornerRadius: max(0, radius), style: .circular).frame(width: now.width, height: now.height).offset(x: now.minX, y: now.minY) }
        }
    }

    /// The panels' colour, not see-through: there is much to read.
    private var solid: Look {
        var solid = look
        solid.panel.alpha = 1
        solid.blur = false
        return solid
    }
}
#endif

/// One panel in its place.
@available(iOS 16.0, macOS 13.0, *)
private struct PanelBox: View {
    let stage: Stage
    let panel: Panel
    let room: CGSize
    let shift: CGFloat
    let keyboard: CGFloat
    /// A sheet: down to its peek (0), as the theme has it (1), or up the whole way (2).
    @State private var level = 1
    @GestureState private var pulled: CGFloat = 0

    var body: some View {
        let at = panel.at
        let left = at.left ?? 0
        let right = at.right ?? 0
        let top = at.top.map { $0 + shift }
        // over the keyboard, if it reaches it
        let bottom = at.bottom.map { max($0, keyboard > 0 ? keyboard + 8 : 0) }
        let width = at.width ?? (at.left != nil && at.right != nil ? room.width - left - right : nil)
        // short of what stands to its right
        let limit = at.left != nil && width == nil ? stage.document.layout.panels.reduce(room.width - left - 74) { limit, other in
            guard let wide = other.at.width, let edge = other.at.right, other.at.left == nil, other.at.bottom != nil else { return limit }
            return min(limit, room.width - edge - wide - 14 - left)
        } : nil
        let most = max(60, room.height - (top ?? 52 + shift) - (bottom ?? 14))
        let height = (at.height ?? (top != nil && bottom != nil ? most : nil)).map { min($0, most) }.map { sheet($0, most) }

        content(scrolls: height != nil)
            .padding(.vertical, panel.padding[0] + border)
            .padding(.horizontal, panel.padding[1] + border)
            .frame(width: width, height: height, alignment: .top)
            .modifier(Backed(look: stage.look, panel: panel, over: at.top == 0 ? shift : 0))
            .overlay(alignment: .top) { if panel.peek != nil { handle } }
            .covering(panel.id, stage.model)
            .modifier(Fitted(limit: limit))
            .fixedSize(horizontal: width == nil && limit == nil, vertical: height == nil)
            .accessibilityElement(children: .contain)
            .padding(.leading, at.left != nil ? left : 0)
            .padding(.trailing, at.left == nil ? right : 0)
            .padding(.top, top ?? 0)
            .padding(.bottom, top == nil ? bottom ?? 0 : 0)
            .frame(width: room.width, height: room.height, alignment: Alignment(horizontal: at.centre ? .center : at.left != nil ? .leading : .trailing, vertical: top != nil ? .top : .bottom))
            .allowsHitTesting(!panel.pieces.allSatisfy { $0.piece == "credits" })
    }

    /// The fine line round it takes room too.
    private var border: CGFloat { panel.bare || panel.edge != nil ? 0 : 1 }

    private func sheet(_ height: CGFloat, _ most: CGFloat) -> CGFloat {
        guard let peek = panel.peek else { return height }
        return min(max([peek, height, most][level] - pulled, peek), most)
    }

    /// Pulls the sheet up and down; the button does so without a drag.
    private var handle: some View {
        Button { withAnimation(.easeOut(duration: 0.25)) { level = level == 0 ? 1 : level == 1 ? 2 : 0 } } label: {
            Capsule().fill(.white.opacity(0.4)).frame(width: 38, height: 5).frame(maxWidth: .infinity, minHeight: 21).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(level == 2 ? "Lower the panel" : "Raise the panel")
        .highPriorityGesture(pull)
    }

    private var pull: some Gesture {
        DragGesture(minimumDistance: 6, coordinateSpace: .global)
            .updating($pulled) { value, pulled, _ in pulled = value.translation.height }
            .onEnded { value in
                let way = value.predictedEndTranslation.height
                withAnimation(.easeOut(duration: 0.25)) {
                    if way < -60 { level = min(2, level + (way < -400 ? 2 : 1)) }
                    if way > 60 { level = max(0, level - (way > 400 ? 2 : 1)) }
                }
            }
    }

    @ViewBuilder private func content(scrolls: Bool) -> some View {
        let pieces = PiecesView(stage: stage, panel: panel, pieces: panel.pieces, across: false, gap: panel.gap)
        if scrolls, panel.pieces.contains(where: { $0.piece == "sections" }) {
            // to the panel's edges, so that a photo at its top reaches them
            ScrollView {
                pieces.padding(.vertical, panel.padding[0] + border).padding(.horizontal, panel.padding[1] + border)
            }
            .scrollIndicators(.never)
            .scrollDisabled(panel.peek != nil && level == 0)
            .padding(.vertical, -panel.padding[0] - border)
            .padding(.horizontal, -panel.padding[1] - border)
            .simultaneousGesture(panel.peek != nil && level == 0 ? pull : nil)
        } else {
            pieces
        }
    }
}

/// As wide as its content wants to be, up to `limit`.
@available(iOS 16.0, macOS 13.0, *)
private struct Fitted: ViewModifier {
    let limit: CGFloat?

    func body(content: Content) -> some View {
        if let limit { AtMost(limit: limit) { content } } else { content }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct AtMost: Layout {
    let limit: CGFloat

    private func asked(_ proposal: ProposedViewSize, _ subviews: Subviews) -> ProposedViewSize {
        ProposedViewSize(width: min(limit, subviews[0].sizeThatFits(.unspecified).width), height: proposal.height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { subviews[0].sizeThatFits(asked(proposal, subviews)) }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews[0].place(at: bounds.origin, proposal: asked(proposal, subviews))
    }
}

/// A panel's own background and shape.
@available(iOS 16.0, macOS 13.0, *)
private struct Backed: ViewModifier {
    let look: Look
    let panel: Panel
    /// How far a docked panel's colour goes on above it, behind the status bar.
    var over: CGFloat = 0

    func body(content: Content) -> some View {
        let radius = panel.radius ?? look.radius
        if panel.bare {
            content
        } else if let edge = panel.edge {
            content
                .clipped()
                .background((panel.fill ?? look.panel).color.padding(.top, -over))
                .overlay(alignment: edge == "left" ? .leading : edge == "right" ? .trailing : edge == "top" ? .top : .bottom) {
                    let upright = edge == "left" || edge == "right"
                    Rectangle().fill(look.border.color).frame(width: upright ? 1 : nil, height: upright ? nil : 1)
                }
        } else {
            content
                .clipShape(RoundedRectangle(cornerRadius: radius, style: .circular))
                .background(Backing(look: look, radius: radius, fill: panel.fill))
        }
    }
}

/// The card beside what is picked on the map, with a tail to it.
@available(iOS 16.0, macOS 13.0, *)
private struct Callout: View {
    let stage: Stage
    let panel: Panel
    let above: Bool
    @ObservedObject private var pointer = Pointer.shared

    var body: some View {
        if let at = pointer.at {
            Held(point: at, above: above, width: panel.at.width ?? 0, margin: panel.at.left ?? 14) {
                PiecesView(stage: stage, panel: panel, pieces: panel.pieces, across: false, gap: panel.gap)
                    .padding(.vertical, panel.padding[0] + 1)
                    .padding(.horizontal, panel.padding[1] + 1)
                    .modifier(Backed(look: stage.look, panel: panel))
                    .covering(panel.id, stage.model)
                    .accessibilityElement(children: .contain)
                tail(above ? 0 : 90)
                tail(above ? 180 : -90)
            }
        }
    }

    /// Pointing down, turned.
    private func tail(_ degrees: Double) -> some View {
        // the panel's colour over what the blur makes of the map
        let tint = stage.look.panel, light = stage.look.blur ? 1.136 : 1
        return Path { path in
            path.move(to: .zero)
            path.addLine(to: CGPoint(x: 30, y: 0))
            path.addLine(to: CGPoint(x: 15, y: 15))
        }
        .fill(Color(red: tint.red * light, green: tint.green * light, blue: tint.blue * light))
        .frame(width: 30, height: 16)
        .rotationEffect(.degrees(degrees))
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// Holds a card to a point: beside it, or above it; on the other side where it would leave the
/// window, and in sight when the point is not. The card, then its two tails, of which the one on the wrong side goes out of sight.
@available(iOS 16.0, macOS 13.0, *)
private struct Held: Layout {
    let point: CGPoint
    let above: Bool
    let width: CGFloat
    let margin: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { proposal.replacingUnspecifiedDimensions() }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let asked = ProposedViewSize(width: above ? bounds.width - 2 * margin : width, height: nil)
        let size = subviews[0].sizeThatFits(asked)
        var card = CGPoint.zero
        var tail = CGPoint.zero
        let first: Bool
        if above {
            first = point.y - 46 - size.height >= 52
            card = CGPoint(x: margin, y: min(first ? point.y - 46 - size.height : max(point.y + 46, 52), bounds.height - size.height - 14))
            tail = CGPoint(x: min(max(point.x, margin + 40), bounds.width - margin - 40), y: first ? card.y + size.height + 7 : card.y - 7)
        } else {
            first = point.x + 44 + size.width <= bounds.width - 14
            card = CGPoint(x: first ? max(point.x + 44, 14) : min(point.x - 44, bounds.width - 14) - size.width, y: min(max(point.y - 150, point.y + 34 - size.height, 66), bounds.height - size.height - 14))
            tail = CGPoint(x: first ? card.x - 7 : card.x + size.width + 7, y: min(max(point.y, card.y + 34), card.y + size.height - 34))
        }
        let origin = bounds.origin
        subviews[0].place(at: CGPoint(x: origin.x + card.x, y: origin.y + card.y), proposal: asked)
        for (n, right) in [first, !first].enumerated() {
            subviews[n + 1].place(at: right ? CGPoint(x: origin.x + tail.x, y: origin.y + tail.y) : CGPoint(x: -500, y: -500), anchor: .center, proposal: .unspecified)
        }
    }
}

/// A button of the theme's: the accent's (`go`), one with a fill, or one with none.
@available(iOS 16.0, macOS 13.0, *)
struct ThemeButton: ButtonStyle {
    enum Kind { case go, plain, bare }
    let look: Look
    var kind = Kind.plain
    /// An icon's: as wide as it is high.
    var icon = false
    var height: CGFloat?
    var padding: CGFloat = 14
    var fill: Color?
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        let height = scaled(height ?? look.button)
        let shape = RoundedRectangle(cornerRadius: min(look.control, height / 2), style: .circular)
        configuration.label
            .font(.system(size: scaled(look.textSize), weight: kind == .go ? .semibold : .regular))
            .lineLimit(1)
            .padding(.horizontal, icon ? 0 : padding)
            .frame(minWidth: height, minHeight: height, maxHeight: height)
            .foregroundStyle(kind == .go ? look.onAccent.color : look.text.color)
            .background(fill ?? (kind == .go ? look.accent.color : kind == .plain ? look.fill.color : .clear), in: shape)
            .contentShape(shape)
            .opacity(enabled ? configuration.isPressed ? 0.7 : 1 : 0.45)
    }
}
