// What the pieces (Pieces.swift) and the pages (Pages.swift) are made of, and the settings. Shared by
// the iPhone and the Mac app.

import SwiftUI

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
                        model.settingsAt = nil
                        #endif
                        model.send("keys")
                    }
                    #if os(macOS)
                    Button("Keyboard shortcuts") {
                        model.settingsAt = nil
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

@available(iOS 16.0, macOS 13.0, *)
func color(_ tone: String?) -> Color { Model.shared.document?.look.tone(tone) ?? .secondary }

func symbol(_ icon: String) -> String {
    switch icon {
    case "aircraft": return "airplane"
    case "airport": return "airplane.arrival"
    case "trains": return "tram.fill"
    case "ships": return "ferry.fill"
    default: return "mappin.and.ellipse"
    }
}
