import SwiftUI

/// Preview output transform (Rec.709 or a camera log curve with its gamut). Preview only: the
/// DNGs and Export Frame always stay Rec.709. The list and its titles come from the Rust player
/// (`output.rs`), so both apps show the same choices.
enum OutputTransforms {
    static var count: Int { Int(cinefs_output_transform_count()) }

    /// "S-Log3 / S-Gamut3.Cine"
    static func title(_ index: Int) -> String {
        guard let p = cinefs_output_transform_name(UInt32(index)) else { return "Rec.709" }
        return String(cString: p)
    }

    /// Chip text: the curve only ("S-Log3").
    static func shortTitle(_ index: Int) -> String {
        let full = title(index)
        if let r = full.range(of: " / ") { return String(full[..<r.lowerBound]) }
        return full
    }
}

private let amber = Color(red: 0.96, green: 0.62, blue: 0.04)

/// Transport bar chip that picks the preview output; amber while a log curve is on.
struct OutputChip: View {
    @Binding var selection: Int
    @State private var hover = false

    var body: some View {
        let on = selection != 0
        Menu {
            ForEach(0..<OutputTransforms.count, id: \.self) { i in
                Button {
                    selection = i
                } label: {
                    if selection == i {
                        Label(OutputTransforms.title(i), systemImage: "checkmark")
                    } else {
                        Text(OutputTransforms.title(i))
                    }
                }
            }
        } label: {
            HStack(spacing: 4) {
                Text(OutputTransforms.shortTitle(selection))
                Image(systemName: "chevron.down").font(.system(size: 7.5, weight: .bold))
                    .foregroundStyle(.tertiary)
            }
            .font(.system(size: 11.5, weight: .medium))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                Capsule().fill(on ? amber.opacity(hover ? 0.22 : 0.15) : Color.primary.opacity(hover ? 0.10 : 0.05))
            )
            .overlay(Capsule().strokeBorder(on ? amber.opacity(0.45) : Color.primary.opacity(0.10), lineWidth: 0.5))
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .onHover { hover = $0 }
        .help("Preview output: \(OutputTransforms.title(selection)). Log curves are for viewing only; Export Frame and the DNGs are not changed.")
    }
}
