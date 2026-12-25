// The pieces a theme's panels are put together from (crates/core/src/theme.rs, `Kind`). A piece with
// nothing to show is left out. Shared by the iPhone and the Mac app.

import SwiftUI

@available(iOS 16.0, macOS 13.0, *)
extension Stage {
    /// Whether `piece` has anything to show now.
    func shows(_ piece: Piece) -> Bool {
        switch piece.piece {
        case "row", "column": return (piece.items ?? []).contains { $0.piece != "space" && $0.piece != "line" && shows($0) }
        case "title", "hero", "close", "details": return detail != nil
        case "back": return detail != nil || document.mapOnly
        case "photo": return detail?.photo != nil
        case "route": return detail?.origin != nil && detail?.destination != nil
        case "numbers": return !(detail?.numbers ?? []).isEmpty
        case "chart": return detail?.chart != nil
        case "timeline": return !(detail?.timeline ?? []).isEmpty
        case "earlier": return !(detail?.earlier ?? []).isEmpty
        case "sections": return detail != nil
        case "follow": return detail?.following != nil
        case "actions": return detail?.following != nil || detail?.canShow == true || detail?.link != nil
        default: return true
        }
    }
}

/// Pieces under each other, or side by side.
@available(iOS 16.0, macOS 13.0, *)
struct PiecesView: View {
    let stage: Stage
    let panel: Panel
    let pieces: [Piece]
    let across: Bool
    let gap: CGFloat

    var body: some View {
        // a line goes with what follows it
        let shown = Array(pieces.enumerated().filter { n, piece in
            stage.shows(piece) && (piece.piece != "line" || n + 1 == pieces.count || stage.shows(pieces[n + 1]))
        }.map(\.element).enumerated())
        if across {
            HStack(spacing: gap) { ForEach(shown, id: \.offset) { one($0.element, first: false) } }
        } else {
            VStack(alignment: .leading, spacing: gap) { ForEach(shown, id: \.offset) { one($0.element, first: $0.offset == 0) } }
        }
    }

    private func one(_ piece: Piece, first: Bool) -> some View {
        PieceView(stage: stage, panel: panel, piece: piece, across: across)
            // (a search field gives way in a small window)
            .frame(minWidth: piece.piece == "search" ? min(90, piece.width ?? 0) : piece.width, idealWidth: piece.width, maxWidth: piece.width)
            .frame(maxWidth: piece.grow && across ? .infinity : nil, maxHeight: piece.grow && !across ? .infinity : nil, alignment: .topLeading)
            .padding(.horizontal, piece.bleed ? -panel.padding[1] : 0)
            .padding(.top, piece.bleed && first ? -panel.padding[0] : 0)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct PieceView: View {
    let stage: Stage
    let panel: Panel
    let piece: Piece
    let across: Bool

    private var look: Look { stage.look }
    private var model: Model { stage.model }
    private var document: Document { stage.document }

    var body: some View {
        switch piece.piece {
        case "row": PiecesView(stage: stage, panel: panel, pieces: piece.items ?? [], across: true, gap: piece.gap ?? 10).frame(maxHeight: piece.grow ? .infinity : nil)
        case "column": PiecesView(stage: stage, panel: panel, pieces: piece.items ?? [], across: false, gap: piece.gap ?? 10)
        case "space": Color.clear.frame(width: across ? piece.width ?? 0 : 0, height: across ? 0 : piece.height)
        case "line": Rectangle().fill(.white.opacity(0.12)).frame(width: across ? 1 : nil, height: across ? nil : 1)
        case "search": SearchPiece(stage: stage, piece: piece)
        case "modes": ModesPiece(stage: stage, piece: piece)
        case "filters": FiltersPiece(stage: stage, filled: panel.bare)
        case "quickFilters": QuickFilters(stage: stage)
        case "heading": HeadingPiece(stage: stage, piece: piece)
        case "list": ListPiece(stage: stage, piece: piece)
        case "settings": settings
        case "fold":
            icon("sidebar.left", document.folded ? "Show the panel" : "Hide the panel") { model.send("fold", nil, ["on": !document.folded]) }
        case "back": back
        case "photo": if let detail = stage.detail { PhotoPiece(stage: stage, detail: detail, height: piece.height ?? 120, radius: piece.bleed ? 0 : look.tile) }
        case "hero": if let detail = stage.detail { HeroPiece(stage: stage, detail: detail, piece: piece) }
        case "title": if let detail = stage.detail { TitlePiece(stage: stage, detail: detail, piece: piece) }
        case "route": if let detail = stage.detail { RoutePiece(stage: stage, detail: detail, piece: piece) }
        case "numbers": NumbersPiece(look: look, piece: piece, numbers: (stage.detail?.numbers ?? []) + (piece.style == "rows" ? stage.detail?.facts ?? [] : []))
        case "chart": if let chart = stage.detail?.chart { ChartPiece(look: look, chart: chart, height: piece.height ?? 74) }
        case "timeline": TimelinePiece(look: look, steps: stage.detail?.timeline ?? [])
        case "earlier": earlier
        case "sections": if let detail = stage.detail { SectionsPiece(stage: stage, detail: detail) }
        case "actions": if let detail = stage.detail { ActionsPiece(stage: stage, detail: detail, most: piece.most ?? 9) }
        case "follow":
            if let detail = stage.detail {
                let small = piece.style == "text"
                FollowButton(stage: stage, detail: detail, plain: small).fixedSize(horizontal: small, vertical: false)
            }
        case "details":
            Button { model.send("details", nil, ["on": true]) } label: { Text("Details").frame(maxWidth: piece.grow ? .infinity : nil) }.buttonStyle(ThemeButton(look: look))
        case "close": icon("xmark", stage.detail?.back ?? "Close") { model.send("close") }
        case "mapButtons": MapButtons(stage: stage, piece: piece)
        case "openMap":
            Button("Open map") { model.send("mapOnly", nil, ["on": true]) }
                .buttonStyle(ThemeButton(look: look, fill: Color(red: 44 / 255, green: 51 / 255, blue: 66 / 255).opacity(0.92)))
        case "credits": CreditsPiece(text: document.credits)
        default: EmptyView()
        }
    }

    private func icon(_ image: String, _ name: String, _ action: @escaping () -> Void) -> some View { IconButton(look: look, image: image, name: name, action: action) }

    private var settings: some View {
        Button { model.settingsAt = "settings" } label: {
            HStack(spacing: 10) {
                Image(systemName: "gearshape").font(.system(size: 14)).frame(width: 17)
                Text("Settings")
                Spacer()
            }
            .padding(.horizontal, 10).frame(height: 34).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .settingsPopover(model, "settings")
    }

    @ViewBuilder private var back: some View {
        let leave = { document.mapOnly ? model.send("mapOnly", nil, ["on": false]) : model.send("close") }
        if piece.style == "text" {
            Button(action: leave) {
                HStack(spacing: 7) {
                    Image(systemName: "chevron.left").font(.system(size: 12, weight: .medium)).frame(width: 16)
                    Text(document.list.title)
                }
            }
            .padding(.trailing, 6)
            .buttonStyle(ThemeButton(look: look, kind: .bare, padding: 6))
            .accessibilityLabel("Back to \(document.list.title)")
        } else {
            Button(action: leave) { Image(systemName: "chevron.left").font(.system(size: scaled(18), weight: .medium)) }
                .buttonStyle(ThemeButton(look: look, icon: true, fill: Color(red: 20 / 255, green: 26 / 255, blue: 40 / 255).opacity(0.78)))
                .accessibilityLabel(document.mapOnly ? "Back to the details" : "Back to the list")
        }
    }

    private var earlier: some View {
        let rows = (stage.detail?.earlier ?? []).prefix(piece.most ?? 3)
        return VStack(alignment: .leading, spacing: 0) {
            Text("Before this flight").text(look.textSize, .semibold).padding(.bottom, 4)
            ForEach(Array(rows.enumerated()), id: \.offset) { row in
                Rectangle().fill(.white.opacity(0.1)).frame(height: 1)
                HStack(spacing: 10) {
                    Text(row.element.title).fontWeight(.semibold).frame(width: scaled(56), alignment: .leading)
                    Text(row.element.note).foregroundStyle(look.muted.color).frame(maxWidth: .infinity, alignment: .leading)
                    Text(row.element.value).foregroundStyle(look.tone(row.element.tone))
                }
                .lineLimit(1)
                .text(look.textSize)
                .padding(.vertical, 7)
                .accessibilityElement(children: .combine)
            }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct IconButton: View {
    let look: Look
    let image: String
    let name: String
    var filled = false
    var on = false
    let action: () -> Void

    var body: some View {
        Button(action: action) { Image(systemName: image).font(.system(size: scaled(15), weight: .medium)).foregroundStyle(on ? look.accent.color : look.text.color) }
            .buttonStyle(ThemeButton(look: look, kind: filled ? .plain : .bare, icon: true))
            .help(name)
            .accessibilityLabel(name)
    }
}

@available(iOS 16.0, macOS 13.0, *)
extension View {
    /// The settings beside the button they were opened from; a phone has them in a sheet.
    @ViewBuilder func settingsPopover(_ model: Model, _ id: String) -> some View {
        #if os(macOS)
        modifier(SettingsPopover(model: model, id: id))
        #else
        self
        #endif
    }

    /// The filters beside their button, the map in sight; a phone has them in a sheet.
    @ViewBuilder fileprivate func filtersPopover(_ stage: Stage) -> some View {
        #if os(macOS)
        popover(isPresented: Binding(get: { stage.document.page?.id == "filters" }, set: { if !$0 { stage.model.closeSheet() } })) {
            if let page = stage.document.page { PageView(model: stage.model, page: page).modifier(PopoverLook(look: stage.look)) }
        }
        #else
        self
        #endif
    }
}

#if os(macOS)
/// Watches the model itself: `settingsAt` is not in the document, and a piece is drawn again only when that changes.
@available(macOS 13.0, *)
private struct SettingsPopover: ViewModifier {
    @ObservedObject var model: Model
    let id: String

    func body(content: Content) -> some View {
        content.popover(isPresented: Binding(get: { model.settingsAt == id }, set: { if !$0 { model.settingsAt = nil } })) {
            if let look = model.document?.look { SettingsView(model: model).modifier(PopoverLook(look: look)) }
        }
    }
}

/// A popover in the panels' colour, its arrow too, in place of the system's glass; solid, for its text to read well.
@available(macOS 13.0, *)
private struct PopoverLook: ViewModifier {
    let look: Look

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .foregroundStyle(look.text.color)
            .tint(look.accent.color)
            .frame(width: 360, height: 560)
            .background(Color(red: look.panel.red, green: look.panel.green, blue: look.panel.blue).padding(-40))
    }
}
#endif

// MARK: finding things

@available(iOS 16.0, macOS 13.0, *)
private struct SearchPiece: View {
    let stage: Stage
    let piece: Piece
    @State private var query = ""
    @FocusState private var typing: Bool

    private var search: SearchDoc { stage.document.search }

    var body: some View {
        if piece.style == "tabs" {
            Button { stage.model.send("browse", nil, ["on": !stage.document.browsing]) } label: {
                Image(systemName: stage.document.browsing ? "xmark" : "magnifyingglass").font(.system(size: 20, weight: .medium)).frame(maxWidth: .infinity, maxHeight: .infinity).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(stage.document.browsing ? "Close search" : "Search")
        } else {
            field
        }
    }

    private var field: some View {
        let look = stage.look
        let everything = piece.style == "everything"
        return HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").font(.system(size: scaled(14), weight: .medium)).foregroundStyle(look.muted.color).frame(width: 17)
            TextField("Search", text: $query, prompt: Text(everything ? search.placeholderAll : search.placeholder).foregroundColor(look.muted.color))
                .textFieldStyle(.plain)
                .font(.system(size: scaled(look.textSize)))
                .focused($typing)
                .autocorrectionDisabled()
                .submitLabel(.search)
                .onSubmit { if let first = search.results.first { pick(first) } }
                #if os(macOS)
                .onExitCommand { leave() }
                #endif
            if search.searching { ProgressView().controlSize(.small) }
            if !query.isEmpty || (stage.document.browsing && typing) {
                Button { leave() } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(look.muted.color).frame(width: 28, height: 28).contentShape(Rectangle()) }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Close search")
            }
            #if os(macOS)
            if everything, query.isEmpty, !typing { Text("⌘K").foregroundStyle(look.muted.color).padding(.horizontal, 8).accessibilityHidden(true) }
            #endif
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: scaled(look.field))
        .background(piece.bare ? .clear : look.fill.color, in: RoundedRectangle(cornerRadius: min(look.control, scaled(look.field) / 2), style: .circular))
        .contentShape(Rectangle())
        .onTapGesture { typing = true }
        #if os(macOS)
        .background(Button("") { typing = true }.keyboardShortcut("k", modifiers: .command).opacity(0).accessibilityHidden(true))
        #endif
        .onAppear {
            query = search.query
            #if os(iOS)
            // opened by a button elsewhere
            if stage.document.browsing { typing = true }
            #endif
        }
        .onChange(of: query) { text in
            if text != search.query, !text.isEmpty { stage.model.send("search", nil, ["text": text]) }
            if text.isEmpty, !search.query.isEmpty { stage.model.send("clearSearch") }
        }
        // each mode keeps a search of its own, and picking a result empties it
        .onChange(of: stage.document.mode) { _ in query = search.query }
        .onChange(of: search.query) { text in
            if !typing || text.isEmpty { query = text }
        }
        .onChange(of: search.focus) { _ in typing = true }
        .onChange(of: typing) { on in
            if on { stage.model.send("browse", nil, ["on": true]) }
        }
    }

    private func leave() {
        typing = false
        query = ""
        stage.model.send("clearSearch")
        stage.model.send("browse", nil, ["on": false])
    }

    private func pick(_ result: SearchResult) {
        typing = false
        query = ""
        stage.model.send("result", result.id)
        stage.model.send("browse", nil, ["on": false])
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct ModesPiece: View {
    let stage: Stage
    let piece: Piece

    var body: some View {
        let look = stage.look, document = stage.document
        switch piece.style {
        case "links":
            VStack(spacing: 2) {
                ForEach(document.modes) { mode in
                    let on = mode.id == document.mode
                    button(mode) {
                        HStack(spacing: 10) {
                            modeIcon(mode.id, 14).frame(width: 17)
                            Text(mode.title)
                            Spacer()
                        }
                        .padding(.horizontal, 10)
                        .frame(height: 34)
                        .modifier(Chosen(look: look, on: on, radius: look.filled ? 8 : 4))
                    }
                }
            }
        case "tabs":
            HStack(spacing: 0) {
                tab("Map", Image(systemName: "map"), document.mapOnly) { stage.model.send("mapOnly", nil, ["on": true]) }
                ForEach(document.modes) { mode in
                    tab(mode.title, modeIcon(mode.id, 18), !document.mapOnly && mode.id == document.mode) {
                        stage.model.send("mapOnly", nil, ["on": false])
                        stage.model.send("mode", mode.id)
                    }
                }
            }
        default:
            Segments(look: look, items: document.modes.map { ($0.id, $0.title) }, chosen: document.mode) { stage.model.send("mode", $0) }
        }
    }

    private func button<Label: View>(_ mode: ModeItem, @ViewBuilder _ label: () -> Label) -> some View {
        Button { stage.model.send("mode", mode.id) } label: { label() }
            .buttonStyle(.plain)
            .accessibilityLabel(mode.title)
            .accessibilityAddTraits(mode.id == stage.document.mode ? .isSelected : [])
    }

    /// Drawn in lines, the aircraft flying up.
    private func modeIcon(_ mode: String, _ size: CGFloat) -> some View {
        Image(systemName: mode == "aircraft" ? "airplane" : symbol(mode).replacingOccurrences(of: ".fill", with: ""))
            .font(.system(size: size)).rotationEffect(.degrees(mode == "aircraft" ? -90 : 0))
    }

    private func tab<Icon: View>(_ title: String, _ image: Icon, _ on: Bool, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(spacing: 1) {
                image.font(.system(size: 18)).frame(height: 21)
                Text(title).text(12)
            }
            .foregroundStyle(on ? Color(hex: "#8cc4ff") : stage.look.text.color)
            .frame(maxWidth: .infinity, minHeight: 52, maxHeight: 54)
            .background(on ? Color.white.opacity(0.17) : .clear, in: RoundedRectangle(cornerRadius: 27))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// One of a few, side by side.
@available(iOS 16.0, macOS 13.0, *)
private struct Segments: View {
    let look: Look
    let items: [(id: String, title: String)]
    let chosen: String
    let choose: (String) -> Void

    var body: some View {
        HStack(spacing: 0) {
            ForEach(items, id: \.id) { item in
                let on = item.id == chosen
                Button { choose(item.id) } label: {
                    Text(item.title)
                        .font(.system(size: scaled(look.textSize), weight: on ? .semibold : .regular))
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        .padding(.horizontal, 4)
                        .frame(maxWidth: .infinity, minHeight: look.button > 40 ? 34 : 26)
                        .background(on ? Color.white.opacity(0.2) : .clear, in: Capsule())
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(2)
        .background(.white.opacity(0.09), in: Capsule())
    }
}

/// The chosen row's background.
@available(iOS 16.0, macOS 13.0, *)
private struct Chosen: ViewModifier {
    let look: Look
    let on: Bool
    let radius: CGFloat

    func body(content: Content) -> some View {
        content
            .background(on ? look.filled ? look.accent.color : .white.opacity(0.1) : .clear, in: RoundedRectangle(cornerRadius: radius, style: .circular))
            .overlay(alignment: .leading) { if on, !look.filled { Rectangle().fill(look.accent.color).frame(width: 3) } }
            .contentShape(Rectangle())
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct FiltersPiece: View {
    let stage: Stage
    let filled: Bool

    var body: some View {
        let count = stage.document.filters
        IconButton(look: stage.look, image: "line.3.horizontal.decrease", name: count > 0 ? "Filters, \(count) on" : "Filters", filled: filled) { stage.model.send("filters") }
            .overlay(alignment: .topTrailing) {
                if count > 0 { Circle().fill(stage.look.accent.color).frame(width: 8, height: 8).padding(5).allowsHitTesting(false) }
            }
            .filtersPopover(stage)
    }
}

@available(iOS 16.0, macOS 13.0, *)
private func feet(_ value: Double) -> String { "\(Int(value).formatted(.number.locale(Locale(identifier: "en_US")))) ft" }

/// A few filters in sight: checks, and the highest altitude.
@available(iOS 16.0, macOS 13.0, *)
private struct QuickFilters: View {
    let stage: Stage
    @State private var dragged: Double?

    var body: some View {
        let look = stage.look
        let first = stage.document.quick.first { $0.kind == "checks" }?.id
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(first == nil ? "Filters" : "Show").text(look.small, .semibold).foregroundStyle(look.muted.color)
                Spacer()
                Button(stage.document.filters > 0 ? "All filters (\(stage.document.filters))" : "All filters") { stage.model.send("filters") }
                    .buttonStyle(.plain).font(.system(size: scaled(look.small))).foregroundStyle(look.muted.color)
                    .filtersPopover(stage)
            }
            .padding(.bottom, -6)
            ForEach(stage.document.quick) { item in
                if item.kind == "checks" {
                    VStack(alignment: .leading, spacing: 8) {
                        if item.id != first { Text(item.title).text(look.small, .semibold).foregroundStyle(look.muted.color) }
                        ForEach(item.options ?? []) { option in
                            Toggle(isOn: Binding(get: { option.on ?? false }, set: { stage.model.send("set", item.id, ["value": option.id, "on": $0]) })) {
                                Text(option.title).fixedSize(horizontal: false, vertical: true).padding(.leading, 5)
                            }
                            #if os(macOS)
                            .toggleStyle(.checkbox)
                            #endif
                            .frame(minHeight: 24)
                        }
                    }
                } else {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(item.title).text(look.small, .semibold).foregroundStyle(look.muted.color)
                        Slider(value: Binding(get: { dragged ?? item.high ?? 0 }, set: {
                            dragged = $0
                            stage.model.send("set", item.id, ["low": item.low ?? 0, "high": $0])
                        }), in: (item.min ?? 0)...(item.max ?? 1)) { Text("Highest altitude") } onEditingChanged: { if !$0 { dragged = nil } }
                            .labelsHidden()
                            .controlSize(.small)
                        HStack {
                            Text((item.low ?? 0) > 0 ? feet(item.low ?? 0) : "Ground")
                            Spacer()
                            Text(feet(dragged ?? item.high ?? 0))
                        }
                        .text(look.small)
                        .foregroundStyle(look.muted.color)
                    }
                }
            }
        }
        .padding(.horizontal, 10)
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct HeadingPiece: View {
    let stage: Stage
    let piece: Piece

    var body: some View {
        let look = stage.look, list = stage.document.list
        if piece.style == "text" {
            HStack(spacing: 8) {
                Text(stage.document.modeTitle).text(piece.size ?? 16, .bold).lineLimit(1).accessibilityAddTraits(.isHeader)
                sort(list)
            }
            .padding(.leading, stage.look.button > 40 ? 0 : 4)
        } else {
            HStack(spacing: 6) {
                Text(list.title).text(look.textSize, .semibold).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
                if list.watched {
                    Image(systemName: "eye").font(.system(size: 12)).foregroundStyle(look.muted.color).accessibilityHidden(true)
                    Text("watching").text(look.small).foregroundStyle(look.muted.color)
                } else if list.phase == "rows" {
                    Text("\(list.total)").text(look.small).monospacedDigit().foregroundStyle(look.muted.color)
                }
                sort(list)
            }
            .padding(.horizontal, 10)
        }
    }

    @ViewBuilder private func sort(_ list: ListDoc) -> some View {
        if let sort = list.sort {
            Menu {
                Picker(sort.title, selection: Binding(get: { sort.value ?? "" }, set: { stage.model.send("sort", $0) })) {
                    ForEach(sort.options ?? []) { Text($0.title).tag($0.id) }
                }
                .pickerStyle(.inline)
            } label: { Image(systemName: "arrow.up.arrow.down").font(.system(size: 12)) }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .frame(minWidth: 28, minHeight: 24)
            .accessibilityLabel(sort.title)
        }
    }
}

/// An airline's letters, or what the row is of.
@available(iOS 16.0, macOS 13.0, *)
private struct Mark: View {
    let letters: String
    let icon: String
    let size: CGFloat
    let look: Look

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: look.filled ? max(4, (size / 4).rounded(.down)) : 4, style: .circular)
        Group {
            if letters.isEmpty {
                Image(systemName: symbol(icon)).font(.system(size: size * 0.45)).frame(width: size, height: size).background(look.fill.color, in: shape)
            } else {
                Text(letters).font(.system(size: max(12, size * 0.4).rounded(), weight: .bold)).lineLimit(1).minimumScaleFactor(0.6)
                    .foregroundStyle(Color(hex: "#0b4a78")).frame(width: size, height: size).background(Color(hex: "#eaf3fb"), in: shape)
            }
        }
        .accessibilityHidden(true)
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct ListPiece: View {
    let stage: Stage
    let piece: Piece

    private var look: Look { stage.look }
    private var list: ListDoc { stage.document.list }
    private var search: SearchDoc { stage.document.search }

    var body: some View {
        if piece.style == "chips" {
            chips
        } else if !search.query.isEmpty, !search.results.isEmpty {
            scroll { results }
        } else if piece.style == "table", list.phase == "rows" {
            VStack(spacing: 0) {
                cells(list.columns.map { Text($0).fontWeight(.semibold) }, mark: nil).foregroundStyle(look.muted.color).frame(height: 32)
                    .overlay(alignment: .bottom) { Rectangle().fill(.white.opacity(0.12)).frame(height: 1) }
                    .accessibilityHidden(true)
                scroll(margin: 0) { ForEach(Array(list.rows.enumerated()), id: \.element.id) { line($0.element, odd: $0.offset % 2 == 1) } }
            }
        } else {
            scroll { rows }
        }
    }

    private func scroll<Content: View>(margin: CGFloat = 2, @ViewBuilder _ content: () -> Content) -> some View {
        ScrollView { LazyVStack(alignment: .leading, spacing: margin) { content() } }
            .scrollIndicators(.never)
            .scrollDismissesKeyboard(.interactively)
    }

    @ViewBuilder private var rows: some View {
        if let error = stage.document.error { Message(text: error, retry: { stage.model.send("retryFeed") }).padding(.horizontal, 10) }
        switch list.phase {
        case "loading": ProgressView().frame(maxWidth: .infinity).padding(20)
        case "failed", "empty":
            Group {
                if let all = list.showAll {
                    Message(text: list.message, button: all, retry: { stage.model.send("showAll") })
                } else {
                    Message(text: list.message, retry: list.canRetry == true ? { stage.model.send("retry") } : nil)
                }
            }
            .padding(.horizontal, 10)
        default:
            ForEach(list.rows) { row in
                // on a page of its own the picked row is not marked: what is picked stands above it
                entry(on: row.selected && !piece.bare) { stage.model.send("pick", row.id) } label: { muted in
                    Mark(letters: row.letters, icon: stage.document.mode, size: 32, look: look)
                    words(row.title, row.subtitle, muted)
                    VStack(alignment: .trailing, spacing: 1) {
                        Text(row.value).text(look.small).monospacedDigit().foregroundStyle(muted)
                        if let badge = row.badge { BadgeView(badge: badge) }
                    }
                }
                // highlighted on the map
                .onHover { stage.model.send("hover", $0 ? row.id : "") }
            }
            if list.total > list.rows.count {
                Text("\(list.total - list.rows.count) more. Search or zoom in to see them.").text(look.small).foregroundStyle(look.muted.color).padding(10)
            }
        }
    }

    @ViewBuilder private var results: some View {
        let groups = search.results.map(\.group).reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } }
        ForEach(groups, id: \.self) { group in
            Text(group).text(look.small, .semibold).foregroundStyle(look.muted.color).padding(.horizontal, 10).padding(.top, 6).accessibilityAddTraits(.isHeader)
            ForEach(search.results.filter { $0.group == group }) { result in
                entry(on: false) {
                    stage.model.send("result", result.id)
                    stage.model.send("browse", nil, ["on": false])
                } label: { muted in
                    Mark(letters: "", icon: result.icon, size: 32, look: look)
                    words(result.title, result.subtitle, muted)
                }
            }
        }
    }

    private func words(_ title: String, _ subtitle: String, _ muted: Color) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(title).text(look.textSize, .semibold)
            if !subtitle.isEmpty { Text(subtitle).text(look.small).foregroundStyle(muted) }
        }
        .lineLimit(1)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func entry<Label: View>(on: Bool, _ action: @escaping () -> Void, @ViewBuilder label: (Color) -> Label) -> some View {
        Button(action: action) {
            HStack(spacing: 10) { label(on ? look.text.color : look.muted.color) }
                .padding(.horizontal, 10)
                .padding(.vertical, piece.gap ?? 8)
                .modifier(Chosen(look: look, on: on, radius: look.filled ? 12 : 4))
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(on ? [.isButton, .isSelected] : .isButton)
    }

    private var chips: some View {
        ScrollView(.horizontal) {
            HStack(spacing: piece.gap ?? 8) {
                ForEach(list.rows.prefix(piece.most ?? 12)) { row in
                    let phone = look.button > 40
                    Button { stage.model.send("pick", row.id) } label: {
                        HStack(spacing: 7) {
                            Mark(letters: row.letters, icon: stage.document.mode, size: phone ? 24 : 20, look: look)
                            Text(row.title).fontWeight(row.selected && phone ? .semibold : .regular)
                            if !phone { Text(row.value).font(.system(size: 12)).foregroundStyle(row.selected ? look.text.color : look.muted.color) }
                        }
                        .padding(.leading, 8)
                        .padding(.trailing, phone ? 14 : 12)
                        .frame(height: phone ? 44 : 36)
                        .foregroundStyle(row.selected && look.filled ? look.onAccent.color : look.text.color)
                        .background(row.selected && look.filled ? look.accent.color : look.chip.color, in: RoundedRectangle(cornerRadius: min(look.control, 22), style: .circular))
                        .overlay(alignment: .bottom) { if row.selected, !look.filled { Rectangle().fill(look.accent.color).frame(height: 3) } }
                    }
                    .buttonStyle(.plain)
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(row.selected ? [.isButton, .isSelected] : .isButton)
                }
            }
        }
        .scrollIndicators(.never)
    }

    private func line(_ row: ListRow, odd: Bool) -> some View {
        Button { stage.model.send("pick", row.id) } label: {
            cells([Text(row.title).fontWeight(.semibold)] + row.cells.map { Text($0) } + [Text(row.badge?.text ?? row.value)], mark: Mark(letters: row.letters, icon: stage.document.mode, size: 20, look: look))
                .frame(height: 30)
                .background(row.selected ? look.filled ? look.accent.color : look.accent.color.opacity(0.16) : .white.opacity(odd ? 0.035 : 0))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(row.selected ? [.isButton, .isSelected] : .isButton)
        .onHover { stage.model.send("hover", $0 ? row.id : "") }
    }

    /// A table's line: its columns' shares of the width, the last to the right.
    private func cells(_ texts: [Text], mark: Mark?) -> some View {
        Shares() {
            ForEach(Array(texts.prefix(5).enumerated()), id: \.offset) { cell in
                HStack(spacing: 8) {
                    if cell.offset == 0, let mark { mark }
                    cell.element.lineLimit(1).monospacedDigit()
                }
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity, alignment: cell.offset == 4 ? .trailing : .leading)
            }
        }
        .font(.system(size: 13))
    }
}

/// A table's five cells side by side, each in its share of the width; the fourth, the longest, not in a narrow one.
@available(iOS 16.0, macOS 13.0, *)
private struct Shares: Layout {
    private static let wide: [CGFloat] = [0.247, 0.125, 0.118, 0.32, 0.19]
    private static let narrow: [CGFloat] = [0.36, 0.18, 0.18, 0, 0.28]

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let tallest = subviews.map { $0.sizeThatFits(.unspecified).height }.max() ?? 0
        return CGSize(width: proposal.width ?? 600, height: tallest)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        for (share, view) in zip(bounds.width < 560 ? Self.narrow : Self.wide, subviews) {
            if share == 0 {
                view.place(at: CGPoint(x: -5000, y: -5000), proposal: .zero)
                continue
            }
            view.place(at: CGPoint(x: x, y: bounds.midY), anchor: .leading, proposal: ProposedViewSize(width: share * bounds.width, height: bounds.height))
            x += share * bounds.width
        }
    }
}

// MARK: what is picked

@available(iOS 16.0, macOS 13.0, *)
private struct PhotoPiece: View {
    let stage: Stage
    let detail: Detail
    let height: CGFloat
    let radius: CGFloat

    var body: some View {
        // the photo fills a box it cannot widen
        Color.clear.frame(height: height)
            .overlay {
                AsyncImage(url: detail.photo.flatMap(URL.init)) { $0.resizable().scaledToFill() } placeholder: { Rectangle().fill(stage.look.fill.color) }
            }
            .clipShape(RoundedRectangle(cornerRadius: radius, style: .circular))
            .accessibilityElement()
            .accessibilityLabel("Photo of \(detail.title)")
            .accessibilityHint(detail.photoCredit ?? "")
            .overlay(alignment: .bottom) { if height >= 80 { PhotoCaption(model: stage.model, detail: detail) } }
            .help(detail.photoCredit ?? "")
    }
}

/// Who took the photo, and the way to the others.
@available(iOS 16.0, macOS 13.0, *)
private struct PhotoCaption: View {
    let model: Model
    let detail: Detail

    var body: some View {
        HStack(spacing: 2) {
            if let credit = detail.photoCredit {
                if let page = detail.photoLink.flatMap(URL.init) {
                    SwiftUI.Link(credit, destination: page)
                } else {
                    Text(credit)
                }
            }
            Spacer()
            if let photos = detail.photos, photos > 1 {
                step("Previous photo", "chevron.left", -1)
                Text("\(detail.photoAt ?? 1)/\(photos)").monospacedDigit()
                step("Next photo", "chevron.right", 1)
            }
        }
        .font(.system(size: 11))
        .lineLimit(1)
        .foregroundStyle(.white)
        .shadow(color: .black, radius: 2)
        .padding(.horizontal, 10)
        .frame(height: 28)
    }

    private func step(_ name: String, _ image: String, _ by: Int) -> some View {
        Button { model.send("photo", nil, ["value": by]) } label: { Image(systemName: image).frame(width: 28, height: 28).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .accessibilityLabel(name)
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct FollowButton: View {
    let stage: Stage
    let detail: Detail
    /// Its word alone.
    var plain = false

    var body: some View {
        let following = detail.following ?? false
        Button { stage.model.send("follow") } label: {
            HStack(spacing: 7) {
                if !plain { Image(systemName: following ? "location.fill" : "location").font(.system(size: scaled(13), weight: .semibold)) }
                Text(following ? "Following" : "Follow")
            }
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(ThemeButton(look: stage.look, kind: .go))
        .accessibilityAddTraits(following ? .isSelected : [])
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct HeroPiece: View {
    let stage: Stage
    let detail: Detail
    let piece: Piece

    var body: some View {
        let look = stage.look
        let whole = piece.height ?? 236
        // a panel's own hero needs less room without a photo; a page's keeps its place
        let height = detail.photo == nil && piece.bleed ? min(whole, 130) : whole
        ZStack(alignment: .bottom) {
            if detail.photo != nil { PhotoPiece(stage: stage, detail: detail, height: height, radius: 0) } else { Rectangle().fill(look.fill.color).frame(height: height) }
            LinearGradient(stops: [.init(color: Color(red: 10 / 255, green: 16 / 255, blue: 30 / 255).opacity(0.12), location: 0.35), .init(color: Color(red: 10 / 255, green: 16 / 255, blue: 30 / 255).opacity(0.86), location: 1)], startPoint: .top, endPoint: .bottom)
                .frame(height: height)
                .allowsHitTesting(false)
            HStack(alignment: .bottom, spacing: 10) {
                Button { stage.model.send("details", nil, ["on": true]) } label: {
                    VStack(alignment: .leading, spacing: 0) {
                        Text(detail.title).text(piece.size ?? 34, .bold, height: 1.1).minimumScaleFactor(0.6)
                        Text([detail.subtitle, detail.registration ?? ""].filter { !$0.isEmpty }.joined(separator: " · ")).text(look.small + 1).minimumScaleFactor(0.85)
                    }
                    .lineLimit(1)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint("Shows all details")
                Spacer(minLength: 0)
                if detail.loading == true { ProgressView().controlSize(.small) }
                if detail.following != nil { FollowButton(stage: stage, detail: detail).fixedSize() }
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 14)
        }
        .overlay(alignment: .topTrailing) { PhotoCaption(model: stage.model, detail: detail).padding(.top, stage.look.button > 40 ? 52 : 8) }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct TitlePiece: View {
    let stage: Stage
    let detail: Detail
    let piece: Piece

    var body: some View {
        let look = stage.look
        let plain = piece.style == "text"
        HStack(spacing: 10) {
            if !plain {
                // (smaller in a column of a given width)
                let size: CGFloat = piece.width == nil ? 38 : 34
                if let logo = detail.logo.flatMap(URL.init) {
                    AsyncImage(url: logo) { image in
                        image.resizable().scaledToFit().padding(3).frame(width: size, height: size).background(.white, in: RoundedRectangle(cornerRadius: look.filled ? (size / 4).rounded(.down) : 4, style: .circular))
                    } placeholder: { Mark(letters: detail.letters ?? "", icon: detail.kind, size: size, look: look) }
                        .accessibilityHidden(true)
                } else {
                    Mark(letters: detail.letters ?? "", icon: detail.kind, size: size, look: look)
                }
            }
            Button { stage.model.send("details", nil, ["on": true]) } label: {
                VStack(alignment: .leading, spacing: 1) {
                    Text(detail.title).text(piece.size ?? look.textSize + 5, .bold).minimumScaleFactor(0.7)
                    let under = plain ? detail.short ?? detail.subtitle : detail.subtitle
                    if !under.isEmpty { Text(under).text(look.small).foregroundStyle(look.muted.color) }
                    if !detail.badges.isEmpty { HStack { ForEach(detail.badges, id: \.text) { BadgeView(badge: $0) } } }
                }
                .lineLimit(1)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint("Shows all details")
            Spacer(minLength: 0)
            if detail.loading == true { ProgressView().controlSize(.small) }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct RoutePiece: View {
    let stage: Stage
    let detail: Detail
    let piece: Piece

    var body: some View {
        if let from = detail.origin, let to = detail.destination {
            if piece.style == "text" { overMap(to) } else { route(from, to) }
        }
    }

    private func route(_ from: RouteEnd, _ to: RouteEnd) -> some View {
        let look = stage.look
        return VStack(spacing: 7) {
            HStack(spacing: 10) {
                code(from, "origin")
                Text(detail.left.map { "\($0) left" } ?? "").text(look.textSize).frame(maxWidth: .infinity).minimumScaleFactor(0.8)
                code(to, "destination")
            }
            .lineLimit(1)
            GeometryReader { space in
                Capsule().fill(.white.opacity(0.18))
                Capsule().fill(look.accent.color).frame(width: space.size.width * min(max(detail.progress?.value ?? 0, 0), 1))
            }
            .frame(height: 5)
            .accessibilityElement()
            .accessibilityLabel("Flight progress")
            .accessibilityValue("\(Int((detail.progress?.value ?? 0) * 100)) percent")
            HStack(alignment: .top, spacing: 8) {
                end(from, .leading)
                Spacer(minLength: 0)
                end(to, .trailing)
            }
        }
    }

    private func code(_ end: RouteEnd, _ command: String) -> some View {
        Button { stage.model.send(command) } label: { Text(end.code.isEmpty ? "–" : end.code).tracking(-0.3).text(piece.size ?? 28, .bold) }
            .buttonStyle(.plain)
            .disabled(end.code.isEmpty)
            .accessibilityLabel(end.city.isEmpty ? end.code : end.city)
    }

    private func end(_ end: RouteEnd, _ side: HorizontalAlignment) -> some View {
        let look = stage.look
        let note = end.note ?? ""
        return VStack(alignment: side, spacing: 1) {
            if !end.city.isEmpty { Text(end.city).text(look.small) }
            if !end.time.isEmpty { (Text(end.time) + Text(note.isEmpty ? "" : " · ") + Text(note).foregroundColor(look.tone(end.tone))).text(look.small) }
        }
        .lineLimit(1)
        .foregroundStyle(look.muted.color)
        .accessibilityElement(children: .combine)
    }

    /// Over the map in its window: who, how high and fast, how long to go.
    private func overMap(_ to: RouteEnd) -> some View {
        let numbers = detail.numbers ?? []
        return Button { stage.model.send("details", nil, ["on": true]) } label: {
            HStack(alignment: .bottom) {
                VStack(alignment: .leading, spacing: 0) {
                    Text(detail.title).text(18, .bold)
                    Text(numbers.prefix(2).map(\.text).joined(separator: " · ")).text(13)
                }
                Spacer()
                VStack(alignment: .trailing, spacing: 0) {
                    Text(detail.left ?? "").text(18, .bold)
                    Text(to.city.isEmpty ? "" : "to \(to.city)").text(13)
                }
            }
            .lineLimit(1)
            .shadow(color: .black, radius: 2, y: 1)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint("Shows all details")
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct NumbersPiece: View {
    let look: Look
    let piece: Piece
    let numbers: [Number]

    var body: some View {
        let shown = Array(numbers.prefix(piece.most ?? 4).enumerated())
        switch piece.style {
        case "text":
            let line = Array(numbers.prefix(3).enumerated())
            HStack(spacing: 0) {
                ForEach(line, id: \.offset) { item in
                    Text(item.element.text).text(look.textSize, .semibold).frame(maxWidth: .infinity, alignment: item.offset == 0 ? .leading : item.offset == line.count - 1 ? .trailing : .center)
                        .accessibilityLabel("\(item.element.title) \(item.element.text)")
                }
            }
            .lineLimit(1)
        case "dials":
            HStack(alignment: .top, spacing: piece.gap ?? 14) { ForEach(shown, id: \.offset) { Dial(look: look, number: $0.element, size: piece.size ?? 92) } }
                .frame(maxWidth: look.button > 40 ? .infinity : nil)
        case "rows":
            VStack(spacing: 0) {
                ForEach(shown, id: \.offset) { item in
                    HStack(spacing: 8) {
                        Text(item.element.title).foregroundStyle(look.muted.color)
                        Spacer()
                        Text(item.element.text).fontWeight(.semibold)
                    }
                    .text(look.textSize)
                    .padding(.vertical, look.button > 40 ? 11 : 7)
                    .overlay(alignment: .bottom) { Rectangle().fill(.white.opacity(0.09)).frame(height: 1) }
                    .padding(.bottom, 1)
                    .accessibilityElement(children: .combine)
                }
            }
        default:
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 8), GridItem(.flexible())], spacing: 8) {
                ForEach(shown, id: \.offset) { item in
                    VStack(alignment: .leading, spacing: 0) {
                        Text(item.element.title).text(look.small).foregroundStyle(look.muted.color)
                        Text(item.element.text).text(piece.size ?? 20, .semibold).minimumScaleFactor(0.7)
                    }
                    .lineLimit(1)
                    .padding(.vertical, 9)
                    .padding(.horizontal, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(look.fill.color, in: RoundedRectangle(cornerRadius: look.tile, style: .circular))
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct Dial: View {
    let look: Look
    let number: Number
    let size: CGFloat

    var body: some View {
        let stroke = size * 0.05
        VStack(spacing: 4) {
            ZStack {
                if let turn = number.turn {
                    Circle().trim(from: 0, to: 0.997).stroke(.white.opacity(0.16), style: StrokeStyle(lineWidth: stroke, dash: [size * 0.015, size * 0.095]))
                    Image(systemName: "airplane").font(.system(size: size * 0.3)).foregroundStyle(look.accent.color).rotationEffect(.degrees(turn - 90))
                } else {
                    Circle().trim(from: 0, to: 0.75).stroke(.white.opacity(0.16), lineWidth: stroke).rotationEffect(.degrees(135))
                    Circle().trim(from: 0, to: 0.75 * number.share).stroke(look.accent.color, style: StrokeStyle(lineWidth: stroke, lineCap: .round)).rotationEffect(.degrees(135))
                    VStack(spacing: 0) {
                        Text(number.value).text((size * 0.2).rounded(), .bold, height: 1.1).minimumScaleFactor(0.7)
                        Text(number.unit).text(12, height: 1.1).foregroundStyle(look.muted.color)
                    }
                    .lineLimit(1)
                    .padding(.horizontal, stroke * 2)
                }
            }
            .frame(width: size * 0.84, height: size * 0.84)
            .frame(width: size, height: size)
            Text(number.turn == nil ? number.title : "\(number.title) \(number.value)").text(min(look.small, 12)).lineLimit(1).fixedSize().foregroundStyle(look.muted.color)
        }
        .frame(width: size)
        .accessibilityElement()
        .accessibilityLabel(number.title)
        .accessibilityValue(number.text)
    }
}

/// The altitude over the flight, read by pointing at it.
@available(iOS 16.0, macOS 13.0, *)
private struct ChartPiece: View {
    let look: Look
    let chart: AltitudeChart
    let height: CGFloat
    @State private var at: Double?

    var body: some View {
        let first = chart.points.first?.t ?? 0
        let span = max((chart.points.last?.t ?? 1) - first, 1)
        let point = at.flatMap { at in chart.points.min { abs($0.t - at) < abs($1.t - at) } }
        VStack(spacing: 5) {
            HStack {
                Text("Altitude").text(look.textSize, .semibold)
                Spacer()
                Text(point?.text ?? chart.empty ?? chart.zone).text(look.small).monospacedDigit().foregroundStyle(look.muted.color).lineLimit(1)
            }
            if chart.empty == nil {
                GeometryReader { space in
                    let place = { (p: AltitudeChart.Point) in
                        CGPoint(x: space.size.width * (p.t - first) / span, y: space.size.height * (1 - p.altitude / max(chart.top, 1)))
                    }
                    let line = Path { path in for (n, p) in chart.points.enumerated() { n == 0 ? path.move(to: place(p)) : path.addLine(to: place(p)) } }
                    ForEach(1..<3) { Rectangle().fill(.white.opacity(0.12)).frame(height: 1).offset(y: space.size.height * CGFloat($0) / 3) }
                    Path { path in
                        path.addPath(line)
                        path.addLine(to: CGPoint(x: space.size.width, y: space.size.height))
                        path.addLine(to: CGPoint(x: 0, y: space.size.height))
                    }
                    .fill(look.accent.color.opacity(0.25))
                    line.stroke(look.accent.color, style: StrokeStyle(lineWidth: 2, lineJoin: .round))
                    if let point { Circle().fill(look.accent.color).frame(width: 8, height: 8).position(place(point)) }
                    Rectangle().fill(.clear).contentShape(Rectangle())
                        .onContinuousHover { phase in
                            if case .active(let to) = phase { at = first + to.x / space.size.width * span } else { at = nil }
                        }
                        #if os(iOS)
                        // held first, or what is under the finger would not scroll
                        .gesture(LongPressGesture(minimumDuration: 0.15).sequenced(before: DragGesture(minimumDistance: 0)).onChanged { value in
                            if case .second(true, let drag?) = value { at = first + drag.location.x / space.size.width * span }
                        }.onEnded { _ in at = nil })
                        #endif
                }
                .frame(height: height)
                Ticks(places: chart.xTicks.map { ($0.at - first) / span }) { ForEach(Array(chart.xTicks.enumerated()), id: \.offset) { Text($0.element.text).text(look.small).fixedSize() } }
                    .foregroundStyle(look.muted.color)
            }
        }
        .accessibilityElement()
        .accessibilityLabel("Altitude. \(chart.summary)")
    }
}

/// Texts in the middle of their places along the width, kept inside it; those that would touch the one before are
/// left out.
@available(iOS 16.0, macOS 13.0, *)
private struct Ticks: Layout {
    let places: [Double]

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        CGSize(width: proposal.width ?? 200, height: subviews.first?.sizeThatFits(.unspecified).height ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var end = bounds.minX - 1
        for (place, view) in zip(places, subviews) {
            let width = view.sizeThatFits(.unspecified).width
            let x = max(bounds.minX, min(bounds.minX + bounds.width * place - width / 2, bounds.maxX - width))
            let fits = x >= end
            view.place(at: fits ? CGPoint(x: x, y: bounds.minY) : CGPoint(x: -5000, y: -5000), proposal: .unspecified)
            if fits { end = x + width + 1 }
        }
    }
}

/// Where it left, where it is, where it lands.
@available(iOS 16.0, macOS 13.0, *)
private struct TimelinePiece: View {
    let look: Look
    let steps: [Step]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(steps.enumerated()), id: \.offset) { entry in
                let step = entry.element
                let last = entry.offset == steps.count - 1
                let note = step.note ?? ""
                HStack(alignment: .top, spacing: 12) {
                    dot(step.state).padding(.top, 3).frame(width: 24)
                    VStack(alignment: .leading, spacing: 1) {
                        HStack(spacing: 8) {
                            Text(step.title).frame(maxWidth: .infinity, alignment: .leading)
                            Text(step.value)
                        }
                        .text(look.textSize + 1, .semibold)
                        if !note.isEmpty || !step.rest.isEmpty {
                            (Text(note).foregroundColor(look.tone(step.tone)) + Text(note.isEmpty || step.rest.isEmpty ? "" : " · ") + Text(step.rest))
                                .text(look.button > 40 ? look.small : look.small + 1)
                                .foregroundStyle(look.muted.color)
                        }
                    }
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .padding(.bottom, last ? 0 : 16)
                }
                .background(alignment: .topLeading) {
                    if !last { Rectangle().fill(step.state == "ahead" ? .white.opacity(0.22) : look.accent.color).frame(width: 3).padding(.top, 18).padding(.bottom, -4).padding(.leading, 10.5) }
                }
                .accessibilityElement(children: .combine)
            }
        }
    }

    @ViewBuilder private func dot(_ state: String) -> some View {
        switch state {
        case "now":
            Circle().fill(look.accent.color).frame(width: 20, height: 20)
                .overlay { Image(systemName: "airplane").font(.system(size: 11)).rotationEffect(.degrees(-90)).foregroundStyle(look.onAccent.color) }
        case "done": Circle().fill(look.accent.color).frame(width: 14, height: 14)
        default: Circle().fill(Color(hex: "#0c1224")).overlay { Circle().strokeBorder(Color(hex: "#8c97a8"), lineWidth: 3) }.frame(width: 14, height: 14)
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct ActionsPiece: View {
    let stage: Stage
    let detail: Detail
    let most: Int

    var body: some View {
        let look = stage.look
        HStack(spacing: 8) {
            if detail.following != nil { FollowButton(stage: stage, detail: detail) }
            if detail.canShow == true { Button("Show on map") { stage.model.send("showAirport") }.buttonStyle(ThemeButton(look: look, kind: .go)) }
            if detail.kind == "flight" {
                Button("Route") { stage.model.send("tab", "route") }.buttonStyle(ThemeButton(look: look))
                Button("Aircraft") { stage.model.send("tab", "aircraft") }.buttonStyle(ThemeButton(look: look))
            }
            if most > 3 || detail.kind != "flight" {
                Menu { MoreItems(model: stage.model, detail: detail) } label: {
                    Image(systemName: "ellipsis").font(.system(size: scaled(15), weight: .semibold)).frame(width: scaled(look.button), height: scaled(look.button))
                        .background(look.fill.color, in: RoundedRectangle(cornerRadius: min(look.control, look.button / 2), style: .circular)).contentShape(Rectangle())
                }
                .menuStyle(.button)
                .buttonStyle(.plain)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel("More")
            }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct MoreItems: View {
    let model: Model
    let detail: Detail

    var body: some View {
        if detail.kind == "flight" {
            Button("All details") { model.send("tab", "") }
            Button("Earlier flights") { model.send("tab", "history") }
        }
        if detail.canReload == true { Button("Reload") { model.send("reload") }.disabled(detail.reloading == true) }
        if let link = detail.link, let url = URL(string: link.url) { SwiftUI.Link(link.title, destination: url) }
    }
}

/// Everything else there is to know, under headings of its own.
@available(iOS 16.0, macOS 13.0, *)
private struct SectionsPiece: View {
    let stage: Stage
    let detail: Detail

    var body: some View {
        let look = stage.look
        VStack(alignment: .leading, spacing: 14) {
            if let tabs = detail.tabs, !tabs.isEmpty {
                Segments(look: look, items: tabs.map { ($0.id, $0.title) }, chosen: detail.tab ?? "") { stage.model.send("tab", $0) }
                if detail.chart != nil, let chart = detail.chart { ChartExtras(model: stage.model, chart: chart) }
            }
            if let note = detail.note { Text(note).font(.system(size: scaled(look.small))).foregroundStyle(look.muted.color) }
            ForEach(detail.sections, id: \.title) { section in
                if !section.rows.isEmpty || !(section.note ?? "").isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        if !section.title.isEmpty { Text(section.title).text(look.textSize, .semibold).padding(.bottom, 4).accessibilityAddTraits(.isHeader) }
                        ForEach(Array(section.rows.enumerated()), id: \.offset) { row in
                            Rectangle().fill(.white.opacity(0.09)).frame(height: 1)
                            FactRow(model: stage.model, row: row.element).padding(.vertical, 7)
                        }
                        if let note = section.note, !note.isEmpty {
                            Text(note).font(.system(size: scaled(look.small))).foregroundStyle(look.muted.color).fixedSize(horizontal: false, vertical: true).padding(.top, 4)
                        }
                    }
                }
            }
            if let board = detail.board { VStack(alignment: .leading, spacing: 12) { BoardView(model: stage.model, board: board) } }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: the map

@available(iOS 16.0, macOS 13.0, *)
private struct MapButtons: View {
    let stage: Stage
    let piece: Piece

    var body: some View {
        let shape = piece.style == "tall" ? AnyLayout(VStackLayout(spacing: piece.gap ?? 2)) : AnyLayout(HStackLayout(spacing: piece.gap ?? 2))
        let most = piece.most ?? 5
        let look = stage.look, model = stage.model
        shape {
            IconButton(look: look, image: "map", name: "Map style and settings") { model.settingsAt = "map" }.settingsPopover(model, "map")
            let tilted = stage.document.tilted
            Button { model.send("tilt") } label: { Text(tilted ? "2D" : "3D").fontWeight(.semibold) }
                .buttonStyle(ThemeButton(look: look, kind: .bare, icon: true))
                .help(tilted ? "Look straight down" : "Tilt to 3D")
                .accessibilityLabel(tilted ? "Look straight down" : "Tilt to 3D")
            if most > 2 {
                IconButton(look: look, image: "safari", name: "North up") { model.send("north") }.rotationEffect(.degrees(-stage.document.bearing))
            }
            #if os(macOS)
            if most > 3 {
                IconButton(look: look, image: "plus", name: "Zoom in") { model.send("zoom", nil, ["value": 1]) }
                IconButton(look: look, image: "minus", name: "Zoom out") { model.send("zoom", nil, ["value": -1]) }
            }
            #endif
        }
    }
}

/// The map data's credits, which its licences ask for in sight.
@available(iOS 16.0, macOS 13.0, *)
private struct CreditsPiece: View {
    let text: String

    var body: some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 12)).lineLimit(2)
            Image(systemName: "info.circle").font(.system(size: 11)).accessibilityHidden(true)
        }
        .foregroundStyle(Color(hex: "#d5dbe6"))
        .shadow(color: .black, radius: 1.5, y: 1)
        .frame(maxWidth: 300, alignment: .leading)
    }
}
