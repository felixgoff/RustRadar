// The interface in SwiftUI, shared by the iPhone and the Mac app. Each platform's Host.swift puts
// `PanelView`, `ControlsView` and `CreditsView` over the map.

import SwiftUI

@available(iOS 16.0, macOS 13.0, *)
struct PanelView: View {
    @ObservedObject var model: Model

    var body: some View {
        VStack(spacing: 0) {
            if let document = model.document {
                ForEach(document.notices) { NoticeView(model: model, notice: $0) }
                #if os(macOS)
                // the filters keep the map in sight; the other pages are sheets
                if let page = document.page, page.id == "filters" {
                    PageView(model: model, page: page)
                } else {
                    main(document)
                }
                #else
                main(document)
                #endif
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .sheet(isPresented: Binding(get: { sheetOpen }, set: { if !$0 { model.closeSheet() } })) { SheetView(model: model) }
    }

    private var sheetOpen: Bool {
        let page = model.document?.page
        #if os(macOS)
        return page != nil && page?.id != "filters"
        #else
        return page != nil || model.settingsOpen
        #endif
    }

    @ViewBuilder private func main(_ document: Document) -> some View {
        if let detail = document.detail {
            DetailView(model: model, detail: detail)
        } else {
            BrowseView(model: model, document: document)
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct BrowseView: View {
    let model: Model
    let document: Document
    @State private var query = ""
    @FocusState private var typing: Bool

    var body: some View {
        VStack(spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField(document.search.placeholder, text: $query)
                    .textFieldStyle(.plain)
                    .focused($typing)
                    .autocorrectionDisabled()
                    .submitLabel(.search)
                    .onSubmit {
                        if let first = document.search.results.first { pick(first) }
                    }
                if document.search.searching {
                    ProgressView().controlSize(.small)
                }
                if !query.isEmpty {
                    Button {
                        query = ""
                        model.send("clearSearch")
                    } label: {
                        Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Clear search")
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 9)
            .background(.quaternary, in: RoundedRectangle(cornerRadius: 10))
            .overlay(alignment: .trailing) { filters.offset(x: 44) }
            .padding(.trailing, 44)
            .padding(.horizontal)

            Picker("Show", selection: Binding(get: { document.mode }, set: { model.send("mode", $0) })) {
                ForEach(document.modes) { Text($0.title).tag($0.id) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .padding(.horizontal)

            if !query.isEmpty, !document.search.results.isEmpty {
                results
            } else {
                list
            }
        }
        .padding(.top, 18)
        .onAppear { query = document.search.query }
        .onChange(of: query) { text in
            if text != document.search.query, !text.isEmpty { model.send("search", nil, ["text": text]) }
            if text.isEmpty, !document.search.query.isEmpty { model.send("clearSearch") }
        }
        // each mode keeps a search of its own, and picking a result empties it
        .onChange(of: document.mode) { _ in query = document.search.query }
        .onChange(of: document.search.query) { text in
            if !typing { query = text }
        }
        .onChange(of: document.search.focus) { _ in typing = true }
    }

    private var filters: some View {
        Button { model.send("filters") } label: {
            Image(systemName: document.filters > 0 ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
                .font(.title2)
                .foregroundStyle(document.filters > 0 ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                .frame(width: 44, height: 40)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Filters")
        .accessibilityLabel(document.filters > 0 ? "Filters, \(document.filters) on" : "Filters")
    }

    private func pick(_ result: SearchResult) {
        typing = false
        query = ""
        model.send("result", result.id)
    }

    private var results: some View {
        List {
            ForEach(groups, id: \.self) { group in
                Section(group) {
                    ForEach(document.search.results.filter { $0.group == group }) { result in
                        Button { pick(result) } label: {
                            HStack(spacing: 12) {
                                Image(systemName: symbol(result.icon)).foregroundStyle(.tint).frame(width: 24)
                                TwoLines(title: result.title, subtitle: result.subtitle)
                            }
                        }
                        .buttonStyle(.plain)
                    }
                }
                .listRowBackground(Color.clear)
            }
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
    }

    private var groups: [String] {
        document.search.results.map(\.group).reduce(into: []) { if !$0.contains($1) { $0.append($1) } }
    }

    private var list: some View {
        List {
            Section {
                if let error = document.error {
                    Message(text: error, retry: { model.send("retryFeed") })
                }
                switch document.list.phase {
                case "loading":
                    HStack { Spacer(); ProgressView(); Spacer() }
                case "failed", "empty":
                    if let all = document.list.showAll {
                        Message(text: document.list.message, button: all, retry: { model.send("showAll") })
                    } else {
                        Message(text: document.list.message, retry: document.list.canRetry == true ? { model.send("retry") } : nil)
                    }
                default:
                    ForEach(document.list.rows) { row in
                        Button { model.send("pick", row.id) } label: { RowView(row: row) }
                            .buttonStyle(.plain)
                            // highlighted on the map
                            .onHover { model.send("hover", $0 ? row.id : "") }
                    }
                    if document.list.total > document.list.rows.count {
                        Text("\(document.list.total - document.list.rows.count) more. Search or zoom in to see them.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                }
            } header: {
                HStack {
                    Text(document.list.title)
                    if document.list.phase == "rows" {
                        Text("\(document.list.total)").foregroundStyle(.secondary).monospacedDigit()
                    }
                    Spacer()
                    if let sort = document.list.sort {
                        Picker(sort.title, selection: Binding(get: { sort.value ?? "" }, set: { model.send("sort", $0) })) {
                            ForEach(sort.options ?? []) { Text($0.title).tag($0.id) }
                        }
                        .pickerStyle(.menu)
                        .labelsHidden()
                        .fixedSize()
                    }
                }
            }
            .listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct TwoLines: View {
    let title: String
    let subtitle: String

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.body.weight(.medium)).lineLimit(1)
            if !subtitle.isEmpty {
                Text(subtitle).font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct RowView: View {
    let row: ListRow

    var body: some View {
        HStack {
            TwoLines(title: row.title, subtitle: row.subtitle)
            VStack(alignment: .trailing, spacing: 2) {
                Text(row.value).font(.subheadline).monospacedDigit().foregroundStyle(.secondary)
                if let badge = row.badge { BadgeView(badge: badge) }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(row.selected ? [.isButton, .isSelected] : .isButton)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct BadgeView: View {
    let badge: Badge

    var body: some View {
        Text(badge.text)
            .font(.caption.weight(.medium))
            .foregroundStyle(color(badge.tone))
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(color(badge.tone).opacity(0.16), in: Capsule())
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct Message: View {
    let text: String
    var button = "Try again"
    let retry: (() -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(text).foregroundStyle(.secondary)
            if let retry { Button(button, action: retry) }
        }
        .padding(.vertical, 6)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct DetailView: View {
    let model: Model
    let detail: Detail

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .top) {
                if let logo = detail.logo, let url = URL(string: logo) {
                    LogoView(url: url, size: 36)
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text(detail.title).font(.title2.bold()).lineLimit(2)
                    if !detail.subtitle.isEmpty {
                        Text(detail.subtitle).font(.subheadline).foregroundStyle(.secondary)
                    }
                    if !detail.badges.isEmpty {
                        HStack { ForEach(detail.badges, id: \.text) { BadgeView(badge: $0) } }
                    }
                }
                Spacer()
                if detail.loading == true { ProgressView().controlSize(.small).padding(6) }
                Button { model.send("close") } label: {
                    Image(systemName: "xmark.circle.fill").font(.title2).symbolRenderingMode(.hierarchical).foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(detail.back ?? "Close")
            }
            .padding(.horizontal)
            .padding(.top, 20)
            .padding(.bottom, 10)

            if detail.following != nil || detail.link != nil || detail.canShow == true { actions }

            if let tabs = detail.tabs {
                Picker("Details", selection: Binding(get: { detail.tab ?? "" }, set: { model.send("tab", $0) })) {
                    ForEach(tabs) { Text($0.title).tag($0.id) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .padding(.horizontal)
                .padding(.bottom, 6)
            }

            List {
                if let note = detail.note { Text(note).font(.footnote).foregroundStyle(.secondary) }
                // a flight's other tabs start with what they are about
                if (detail.tab ?? "").isEmpty {
                    if let from = detail.origin, let to = detail.destination { route(from, to) }
                    if let photo = detail.photo, let url = URL(string: photo) { picture(url) }
                }
                if let chart = detail.chart { Section("Altitude") { ChartView(model: model, chart: chart) } }
                ForEach(detail.sections, id: \.title) { section in
                    if !section.rows.isEmpty || !(section.note ?? "").isEmpty {
                        Section {
                            // ids no other section has: the list is one, and would show a row twice
                            ForEach(section.rows.enumerated().map { Line(id: "\(section.title) \($0.offset)", row: $0.element) }) { FactRow(model: model, row: $0.row) }
                            // a row: a Mac's list cuts a footer to one line
                            if let note = section.note, !note.isEmpty {
                                Text(note).font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                            }
                        } header: {
                            Text(section.title)
                        }
                    }
                }
                if let board = detail.board { BoardView(model: model, board: board) }
            }
            #if os(iOS)
            .listStyle(.insetGrouped)
            #else
            .listStyle(.inset)
            #endif
            .scrollContentBackground(.hidden)
        }
    }

    private var actions: some View {
        HStack {
            if let following = detail.following {
                Button { model.send("follow") } label: {
                    Label(following ? "Following" : "Follow", systemImage: following ? "location.fill" : "location")
                        .frame(maxWidth: .infinity)
                }
                .tint(following ? .accentColor : .primary)
            }
            if detail.canReload == true {
                Button { model.send("reload") } label: {
                    Label("Reload", systemImage: "arrow.clockwise").frame(maxWidth: .infinity)
                }
                .disabled(detail.reloading == true)
            }
            if detail.canShow == true {
                Button { model.send("showAirport") } label: { Label("Show on map", systemImage: "scope").frame(maxWidth: .infinity) }
            }
            if let link = detail.link, let url = URL(string: link.url) {
                SwiftUI.Link(destination: url) {
                    Label(link.title, systemImage: "arrow.up.right").frame(maxWidth: .infinity)
                }
            }
        }
        .lineLimit(1)
        .buttonStyle(.bordered)
        .controlSize(.large)
        .padding(.horizontal)
        .padding(.bottom, 6)
    }

    private func route(_ from: RouteEnd, _ to: RouteEnd) -> some View {
        VStack(spacing: 10) {
            HStack(alignment: .top) {
                end(from, "origin", .leading)
                Image(systemName: "airplane").foregroundStyle(.tint).padding(.top, 8).accessibilityHidden(true)
                end(to, "destination", .trailing)
            }
            if let progress = detail.progress {
                ProgressView(value: progress.value).accessibilityLabel("Flight progress")
                Text(progress.text).font(.footnote).foregroundStyle(.secondary).monospacedDigit()
            }
        }
        .padding(.vertical, 4)
    }

    private func end(_ end: RouteEnd, _ command: String, _ alignment: HorizontalAlignment) -> some View {
        Button { model.send(command) } label: {
            VStack(alignment: alignment, spacing: 2) {
                Text(end.code.isEmpty ? "–" : end.code).font(.title.weight(.semibold))
                if !end.city.isEmpty { Text(end.city).font(.subheadline).foregroundStyle(.secondary).lineLimit(1) }
                if !end.time.isEmpty { Text("\(end.label) \(end.time)").font(.footnote).monospacedDigit() }
                if let note = end.note { Text(note).font(.footnote).foregroundStyle(color(end.tone)) }
            }
            .frame(maxWidth: .infinity, alignment: Alignment(horizontal: alignment, vertical: .top))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(end.code.isEmpty)
    }

    private func picture(_ url: URL) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            // the photo fills a box it cannot widen
            Color.clear.frame(height: 180).overlay {
                AsyncImage(url: url) { image in
                    image.resizable().scaledToFill()
                } placeholder: {
                    Rectangle().fill(.quaternary)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .accessibilityLabel("Photo of \(detail.title)")
            HStack {
                if let credit = detail.photoCredit {
                    if let page = detail.photoLink, let url = URL(string: page) {
                        SwiftUI.Link(credit, destination: url)
                    } else {
                        Text(credit).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if let photos = detail.photos, photos > 1 {
                    step("Previous photo", "chevron.left", -1)
                    Text("\(detail.photoAt ?? 1) of \(photos)").monospacedDigit().foregroundStyle(.secondary)
                    step("Next photo", "chevron.right", 1)
                }
            }
            .font(.caption)
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
extension DetailView {
    private func step(_ name: String, _ image: String, _ by: Int) -> some View {
        Button { model.send("photo", nil, ["value": by]) } label: {
            Image(systemName: image).frame(width: 32, height: 28).contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(name)
    }
}

/// An airline's or operator's logo, on white: they are drawn for paper. Nothing where there is none.
@available(iOS 16.0, macOS 13.0, *)
struct LogoView: View {
    let url: URL
    let size: CGFloat

    var body: some View {
        AsyncImage(url: url) { image in
            image.resizable().scaledToFit()
                .frame(width: size, height: size)
                .padding(size / 12)
                .background(.white, in: RoundedRectangle(cornerRadius: size / 4.5))
        } placeholder: {
            EmptyView()
        }
        .accessibilityHidden(true)
    }
}

private struct Line: Identifiable {
    let id: String
    let row: DetailRow
}

@available(iOS 16.0, macOS 13.0, *)
struct FactRow: View {
    let model: Model
    let row: DetailRow

    var body: some View {
        if let then = row.then {
            Button { model.send(then, row.id) } label: {
                // alone it is a button's title; with a value it is a row that leads somewhere
                if row.value.isEmpty { Text(row.label) } else { facts.contentShape(Rectangle()) }
            }
            .buttonStyle(.borderless)
            .foregroundStyle(row.value.isEmpty ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
        } else if let link = row.url, let url = URL(string: link) {
            SwiftUI.Link(row.label, destination: url)
        } else {
            facts
        }
    }

    private var facts: some View {
        HStack(alignment: .firstTextBaseline) {
            if let swatch = row.swatch {
                SwatchView(swatch: swatch)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(row.label)
                if let note = row.note, !note.isEmpty { Text(note).font(.footnote).foregroundStyle(.secondary) }
            }
            Spacer(minLength: 12)
            Text(row.value)
                .monospacedDigit()
                .multilineTextAlignment(.trailing)
                .foregroundStyle((row.tone ?? "").isEmpty ? .secondary : color(row.tone))
                .textSelection(.enabled)
        }
        .opacity(row.dim == true ? 0.5 : 1)
        .accessibilityElement(children: .combine)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct BoardView: View {
    let model: Model
    let board: Board

    var body: some View {
        Section {
            Picker("Board", selection: Binding(get: { board.mode }, set: { model.send("boardMode", $0) })) {
                Text("Departures").tag("departures")
                Text("Arrivals").tag("arrivals")
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            switch board.phase {
            case "loading": HStack { Spacer(); ProgressView(); Spacer() }
            case "failed": Message(text: "Couldn't load the board.", retry: { model.send("boardRetry") })
            case "empty": Text("No flights listed.").foregroundStyle(.secondary)
            default:
                ForEach(Array(board.rows.enumerated()), id: \.offset) { entry in
                    if let day = entry.element.day { Text(day).font(.headline) }
                    row(entry.element)
                }
                if board.more {
                    Button(board.busy ? "Loading…" : "Show more") { model.send("boardMore") }.disabled(board.busy)
                }
            }
        } footer: {
            Text(board.note)
        }
    }

    private func row(_ row: BoardRow) -> some View {
        Button { model.send("boardPick", row.id) } label: {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(row.time).monospacedDigit().font(.body.weight(.medium))
                VStack(alignment: .leading, spacing: 2) {
                    TwoLines(title: row.title, subtitle: row.subtitle)
                    if !row.note.isEmpty { Text(row.note).font(.footnote).foregroundStyle(.secondary) }
                }
                if let status = row.status, !status.isEmpty {
                    Text(status).font(.footnote).multilineTextAlignment(.trailing).foregroundStyle(row.tone == nil ? .secondary : color(row.tone))
                }
            }
        }
        .buttonStyle(.plain)
        .disabled(!row.enabled)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct SettingsView: View {
    @ObservedObject var model: Model

    var body: some View {
        Form {
            if let document = model.document {
                Section("Also show") {
                    ForEach(document.modes.filter { $0.id != document.mode }) { mode in
                        Toggle(mode.title, isOn: Binding(get: { mode.shown }, set: { _ in model.send("alsoShow", mode.id) }))
                    }
                }
                ForEach(document.settings, id: \.title) { group in
                    Section(group.title) {
                        ForEach(group.items) { SettingRow(model: model, item: $0) }
                    }
                }
                Section {
                    Button("API keys and Flightradar24 login") {
                        #if os(macOS)
                        model.settingsOpen = false
                        #endif
                        model.send("keys")
                    }
                    #if os(macOS)
                    Button("Keyboard shortcuts") {
                        model.settingsOpen = false
                        model.send("help")
                    }
                    #endif
                } footer: {
                    Text(document.credits)
                }
            }
        }
        .formStyle(.grouped)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct SettingRow: View {
    let model: Model
    let item: Setting
    @State private var dragged: Double?

    var body: some View {
        switch item.kind {
        case "toggle":
            Toggle(isOn: Binding(get: { item.on ?? false }, set: { model.send("set", item.id, ["on": $0]) })) { label }
        case "choice":
            Picker(selection: Binding(get: { item.value ?? "" }, set: { model.send("set", item.id, ["value": $0]) })) {
                ForEach(item.options ?? []) { Text($0.title).tag($0.id) }
            } label: { label }
        default:
            let value = dragged ?? item.number ?? 1
            VStack(alignment: .leading) {
                HStack { label; Spacer(); Text("\(Int(value.rounded()))×").monospacedDigit().foregroundStyle(.secondary) }
                Slider(value: Binding(get: { value }, set: { dragged = $0; model.send("set", item.id, ["value": $0]) }), in: (item.min ?? 0)...(item.max ?? 1)) {
                    Text(item.title)
                } onEditingChanged: { editing in
                    if !editing { dragged = nil }
                }
                .labelsHidden()
            }
        }
    }

    private var label: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(item.title)
            if !item.hint.isEmpty { Text(item.hint).font(.footnote).foregroundStyle(.secondary) }
        }
    }
}

/// The buttons over the map.
@available(iOS 16.0, macOS 13.0, *)
struct ControlsView: View {
    @ObservedObject var model: Model

    var body: some View {
        VStack(spacing: 10) {
            VStack(spacing: 0) {
                button("Map layers and settings", "square.3.layers.3d") { model.settingsOpen.toggle() }
                #if os(macOS)
                .popover(isPresented: $model.settingsOpen, arrowEdge: .leading) {
                    SettingsView(model: model).frame(width: 360, height: 560)
                }
                #endif
                Divider().frame(width: 32)
                let tilted = model.document?.tilted ?? false
                button(tilted ? "Look straight down" : "Tilt to 3D", tilted ? "view.2d" : "view.3d") { model.send("tilt") }
                if let bearing = model.document?.bearing, abs(bearing) > 0.5 {
                    Divider().frame(width: 32)
                    button("Reset to north up", "location.north.fill") { model.send("north") }
                        .rotationEffect(.degrees(-bearing))
                }
            }
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            #if os(macOS)
            VStack(spacing: 0) {
                button("Zoom in", "plus") { model.send("zoom", nil, ["value": 1]) }
                Divider().frame(width: 32)
                button("Zoom out", "minus") { model.send("zoom", nil, ["value": -1]) }
            }
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            #endif
        }
        .fixedSize()
    }

    private func button(_ name: String, _ image: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: image).font(.system(size: 17, weight: .medium)).frame(width: 44, height: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(name)
        .accessibilityLabel(name)
    }
}

/// The map data's credits, which its licences ask for in sight.
@available(iOS 16.0, macOS 13.0, *)
struct CreditsView: View {
    @ObservedObject var model: Model

    var body: some View {
        Text(model.document?.credits ?? "")
            .font(.system(size: 9))
            .foregroundStyle(.white.opacity(0.85))
            .shadow(color: .black, radius: 1.5)
            .lineLimit(2)
            .allowsHitTesting(false)
    }
}

@available(iOS 16.0, macOS 13.0, *)
func color(_ tone: String?) -> Color {
    switch tone {
    case "good": return .green
    case "warn": return .orange
    case "bad": return .red
    default: return .secondary
    }
}

func symbol(_ icon: String) -> String {
    switch icon {
    case "aircraft": return "airplane"
    case "airport": return "airplane.arrival"
    case "trains": return "tram.fill"
    case "ships": return "ferry.fill"
    default: return "mappin.and.ellipse"
    }
}
