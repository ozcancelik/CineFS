import AppKit
import SwiftUI

// MARK: - CinemaDNG export

/// One CinemaDNG export run (one or more clips into one folder), driven by `cinefs_export_start`.
/// `@unchecked Sendable`: the export thread only passes it around; its state is read and changed
/// exclusively on the main thread.
final class ExportTask: ObservableObject, Identifiable, @unchecked Sendable {
    enum ClipState: Equatable {
        case waiting, running
        case done(String)
        case failed(String)
    }

    struct Clip: Identifiable {
        let id: Int
        let name: String
        var state: ClipState
    }

    let id = UUID()
    let destination: URL
    @Published var clips: [Clip]
    /// Byte progress of the clip being written.
    @Published var bytesDone: UInt64 = 0
    @Published var bytesTotal: UInt64 = 0
    @Published var finished = false
    @Published var cancelled = false
    @Published var cancelling = false
    fileprivate var job: OpaquePointer?

    init(destination: URL, names: [String]) {
        self.destination = destination
        self.clips = names.enumerated().map { Clip(id: $0.offset, name: $0.element, state: .waiting) }
    }

    var doneCount: Int { clips.filter { if case .done = $0.state { return true } else { return false } }.count }
    var failedCount: Int { clips.filter { if case .failed = $0.state { return true } else { return false } }.count }

    /// Overall progress 0...1 (finished clips + the running clip's byte fraction).
    var fraction: Double {
        guard !clips.isEmpty else { return 0 }
        let settled = clips.filter { $0.state != .waiting && $0.state != .running }.count
        let running = bytesTotal > 0 && clips.contains { $0.state == .running } ? Double(bytesDone) / Double(bytesTotal) : 0
        return min(1, (Double(settled) + running) / Double(clips.count))
    }

    /// The folder to show in Finder: the only exported clip folder, else the destination.
    var revealPath: String {
        let written = clips.compactMap { if case .done(let p) = $0.state { return p } else { return nil } }
        return written.count == 1 ? written[0] : destination.path
    }

    func cancel() {
        guard !finished, let job else { return }
        cancelling = true
        cinefs_export_cancel(job)
    }

    /// Applies one event from the export thread (main thread).
    func apply(event: UInt32, clip: Int, done: UInt64, total: UInt64, text: String) {
        switch event {
        case 0:
            guard clips.indices.contains(clip) else { return }
            clips[clip].state = .running
            bytesDone = 0
            bytesTotal = 0
        case 1:
            bytesDone = done
            bytesTotal = total
        case 2, 3:
            guard clips.indices.contains(clip) else { return }
            clips[clip].state = event == 2 ? .done(text) : .failed(text)
        case 4:
            finished = true
            cancelled = text == "cancelled"
            cancelling = false
            if let job { cinefs_export_free(job) }
            job = nil
            for i in clips.indices where clips[i].state == .running || clips[i].state == .waiting {
                clips[i].state = .failed(cancelled ? "Cancelled" : "Not exported")
            }
            cineLog("INFO", "UI: export to '\(destination.path)' finished: \(doneCount) done, \(failedCount) failed\(cancelled ? " (cancelled)" : "")")
        default:
            break
        }
    }
}

/// C callback for `cinefs_export_start`. `ctx` is a retained `ExportTask`, released after the
/// final event (4).
private let exportEventCallback: CineFsExportEventFn = { ctx, event, clip, _, done, total, text in
    guard let ctx else { return }
    let unmanaged = Unmanaged<ExportTask>.fromOpaque(ctx)
    let task = unmanaged.takeUnretainedValue()
    let message = text.map { String(cString: $0) } ?? ""
    let i = Int(clip)
    DispatchQueue.main.async { task.apply(event: event, clip: i, done: done, total: total, text: message) }
    if event == 4 { unmanaged.release() }
}

@MainActor
extension MountManager {
    private enum ExportPref {
        static let folder = "com.ozcancelik.cinefs.exportFolder"
        static let mode = "com.ozcancelik.cinefs.exportMode"
    }

    /// Asks for a destination folder and exports clips `indices` of `item` as CinemaDNG.
    func exportClips(item: ActiveMountItem, indices: [Int]) {
        let indices = indices.filter { item.clips.indices.contains($0) }
        guard !indices.isEmpty else { return }
        let defaults = UserDefaults.standard

        let panel = NSOpenPanel()
        panel.title = indices.count == 1 ? "Export \(item.clips[indices[0]].folderName) as CinemaDNG" : "Export \(indices.count) Clips as CinemaDNG"
        panel.message = "Choose a folder. Each clip gets its own CinemaDNG folder inside it."
        panel.prompt = "Export"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        if let last = defaults.string(forKey: ExportPref.folder), FileManager.default.fileExists(atPath: last) {
            panel.directoryURL = URL(fileURLWithPath: last)
        } else {
            panel.directoryURL = FileManager.default.urls(for: .moviesDirectory, in: .userDomainMask).first
        }

        let popup = NSPopUpButton(frame: .zero, pullsDown: false)
        popup.addItems(withTitles: ["Same as mount (fast, LJ92 passthrough when possible)", "Uncompressed 16-bit"])
        popup.selectItem(at: defaults.integer(forKey: ExportPref.mode) == 3 ? 1 : 0)
        let label = NSTextField(labelWithString: "DNG format:")
        let row = NSStackView(views: [label, popup])
        row.orientation = .horizontal
        row.spacing = 8
        row.edgeInsets = NSEdgeInsets(top: 10, left: 16, bottom: 10, right: 16)
        row.frame = NSRect(x: 0, y: 0, width: 460, height: 44)
        panel.accessoryView = row
        panel.isAccessoryViewDisclosed = true

        NSApp.activate(ignoringOtherApps: true)
        guard panel.runModal() == .OK, let dest = panel.url else { return }
        let mode: UInt32 = popup.indexOfSelectedItem == 1 ? 3 : 0
        defaults.set(dest.path, forKey: ExportPref.folder)
        defaults.set(Int(mode), forKey: ExportPref.mode)

        // Writing into a CineFS volume would go back through the virtual filesystem.
        let destPath = dest.standardizedFileURL.path + "/"
        if mounts.contains(where: { destPath.hasPrefix(URL(fileURLWithPath: $0.summary.mountPoint).standardizedFileURL.path + "/") }) {
            errorMessage = "Choose a folder outside the CineFS volume to export to."
            return
        }

        let task = ExportTask(destination: dest, names: indices.map { item.clips[$0].folderName })
        let ctx = Unmanaged.passRetained(task).toOpaque()
        let job = indices.map { $0 }.withUnsafeBufferPointer { buf -> OpaquePointer? in
            dest.path.withCString { cinefs_export_start(item.handle, buf.baseAddress, buf.count, $0, mode, exportEventCallback, ctx) }
        }
        guard let job else {
            Unmanaged<ExportTask>.fromOpaque(ctx).release()
            errorMessage = "Could not start the export."
            return
        }
        task.job = job
        exports.insert(task, at: 0)
        cineLog("INFO", "UI: export \(indices.count) clip(s) -> '\(dest.path)' (mode \(mode))")
    }

    func dismissExport(_ task: ExportTask) {
        exports.removeAll { $0.id == task.id }
    }
}

/// Card for a CinemaDNG export: overall progress with Cancel, then one row per clip.
struct ExportCardView: View {
    @ObservedObject var task: ExportTask
    @ObservedObject var manager = MountManager.shared

    private var headline: String {
        let n = task.clips.count
        if task.finished {
            if task.cancelled { return "Export cancelled — \(task.doneCount) of \(n) exported" }
            if task.failedCount > 0 { return "Export finished with errors — \(task.doneCount) of \(n) exported" }
            return n == 1 ? "Export finished" : "Export finished — \(n) clips"
        }
        if task.cancelling { return "Cancelling…" }
        let current = min(task.doneCount + task.failedCount + 1, n)
        let bytes = task.bytesTotal > 0
            ? "   \(ByteCountFormatter.string(fromByteCount: Int64(task.bytesDone), countStyle: .file)) / \(ByteCountFormatter.string(fromByteCount: Int64(task.bytesTotal), countStyle: .file))"
            : ""
        return (n == 1 ? "Exporting CinemaDNG…" : "Exporting clip \(current) / \(n)…") + bytes
    }

    private var tone: Color {
        if !task.finished { return .orange }
        return task.failedCount > 0 || task.cancelled ? .red : .green
    }

    private func look(_ state: ExportTask.ClipState) -> (String, String, Color) {
        switch state {
        case .waiting: return ("clock", "Waiting", .secondary)
        case .running: return ("arrow.down.circle", "Writing…", .orange)
        case .done: return ("checkmark.circle.fill", "Done", .green)
        case .failed(let msg): return ("exclamationmark.triangle.fill", msg, .red)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                if task.finished {
                    Image(systemName: task.failedCount > 0 || task.cancelled ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                        .font(.system(size: 17))
                        .foregroundStyle(tone)
                } else {
                    ProgressView().controlSize(.small)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: task.destination.path)
                        .font(.system(size: 14, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.head)
                    Text(headline)
                        .font(.system(size: 11))
                        .foregroundStyle(tone)
                        .monospacedDigit()
                }
                Spacer()
                if task.finished {
                    Button {
                        manager.revealInFinder(path: task.revealPath)
                    } label: {
                        Label("Finder", systemImage: "folder")
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    Button("Close") { manager.dismissExport(task) }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                } else {
                    Button("Cancel") { task.cancel() }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(task.cancelling)
                }
            }
            if !task.finished {
                ProgressView(value: task.fraction)
                    .tint(.orange)
            }
            Divider()
            VStack(alignment: .leading, spacing: 4) {
                ForEach(task.clips) { clip in
                    let (icon, label, color) = look(clip.state)
                    HStack(spacing: 8) {
                        Image(systemName: icon)
                            .foregroundStyle(color)
                            .frame(width: 16)
                        Text(clip.name)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(clip.state == .waiting ? .secondary : .primary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer()
                        Text(label)
                            .font(.system(size: 11))
                            .foregroundStyle(color)
                            .lineLimit(2)
                            .multilineTextAlignment(.trailing)
                            .frame(maxWidth: 320, alignment: .trailing)
                            .help(label)
                    }
                }
            }
        }
        .padding(12)
        .background(
            RoundedRectangle(cornerRadius: 8)
                .fill(Color(nsColor: .controlBackgroundColor))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}
