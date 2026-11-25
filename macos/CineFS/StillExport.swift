import AppKit
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Still frame export (player "Export Frame…")

enum StillStatus: Equatable {
    case saving
    case saved(URL)
    case failed(String)
}

/// Context handed to `cinefs_player_export_still`; retained until its callback runs.
private final class StillRequest {
    weak var controller: PlayerController?
    let url: URL
    init(controller: PlayerController, url: URL) {
        self.controller = controller
        self.url = url
    }
}

private let stillDoneCallback: CineFsStillDoneFn = { ctx, ok, width, height, error in
    guard let ctx else { return }
    let request = Unmanaged<StillRequest>.fromOpaque(ctx).takeRetainedValue()
    let message = error.map { String(cString: $0) } ?? "Unknown error"
    let (w, h) = (width, height)
    DispatchQueue.main.async {
        MainActor.assumeIsolated {
            request.controller?.stillFinished(url: request.url, ok: ok != 0, width: w, height: h, error: message)
        }
    }
}

/// Swaps the file extension in the save panel when the format popup changes.
private final class FormatPopupTarget: NSObject {
    weak var panel: NSSavePanel?
    @objc func changed(_ sender: NSPopUpButton) {
        guard let panel else { return }
        let format = StillFileFormat(rawValue: UInt32(sender.indexOfSelectedItem)) ?? .tiff
        panel.allowedContentTypes = [format.contentType]
        let base = (panel.nameFieldStringValue as NSString).deletingPathExtension
        panel.nameFieldStringValue = base + "." + format.ext
    }
}

/// Matches the `format` argument of `cinefs_player_export_still`.
enum StillFileFormat: UInt32 {
    case png = 0
    case tiff = 1

    var ext: String { self == .png ? "png" : "tif" }
    var contentType: UTType { self == .png ? .png : .tiff }
}

@MainActor
extension PlayerController {
    private enum StillPref {
        static let folder = "com.ozcancelik.cinefs.stillFolder"
        static let format = "com.ozcancelik.cinefs.stillFormat"
    }

    var isSavingStill: Bool { still == .saving }

    /// Pauses, asks where to save the frame on screen and exports it in the background.
    func exportFrame() {
        guard let p = player, !isSavingStill else { return }
        pause()
        let defaults = UserDefaults.standard
        let frame = Int(cinefs_player_shown_frame(p))
        let clipName = item.flatMap { $0.clips.indices.contains(clipIndex) ? $0.clips[clipIndex].folderName : nil } ?? title
        let format = StillFileFormat(rawValue: UInt32(defaults.object(forKey: StillPref.format) as? Int ?? 1)) ?? .tiff

        let panel = NSSavePanel()
        panel.title = "Export Frame"
        panel.message = "Frame \(frame + 1) at full resolution, with the current adjustments."
        panel.prompt = "Export"
        panel.canCreateDirectories = true
        panel.allowedContentTypes = [format.contentType]
        panel.nameFieldStringValue = String(format: "%@_%06d.%@", clipName, frame, format.ext)
        if let last = defaults.string(forKey: StillPref.folder), FileManager.default.fileExists(atPath: last) {
            panel.directoryURL = URL(fileURLWithPath: last)
        } else {
            panel.directoryURL = FileManager.default.urls(for: .picturesDirectory, in: .userDomainMask).first
        }

        let popup = NSPopUpButton(frame: .zero, pullsDown: false)
        popup.addItems(withTitles: ["PNG (8-bit)", "TIFF (16-bit)"])
        popup.selectItem(at: Int(format.rawValue))
        let target = FormatPopupTarget()
        target.panel = panel
        popup.target = target
        popup.action = #selector(FormatPopupTarget.changed(_:))
        let label = NSTextField(labelWithString: "Format:")
        let row = NSStackView(views: [label, popup])
        row.orientation = .horizontal
        row.spacing = 8
        row.edgeInsets = NSEdgeInsets(top: 10, left: 16, bottom: 10, right: 16)
        row.frame = NSRect(x: 0, y: 0, width: 300, height: 44)
        panel.accessoryView = row

        let finish: (NSApplication.ModalResponse) -> Void = { [weak self] response in
            withExtendedLifetime(target) {}
            guard let self, response == .OK, let url = panel.url else { return }
            let chosen = StillFileFormat(rawValue: UInt32(popup.indexOfSelectedItem)) ?? .tiff
            defaults.set(url.deletingLastPathComponent().path, forKey: StillPref.folder)
            defaults.set(Int(chosen.rawValue), forKey: StillPref.format)
            self.startStillExport(to: url, format: chosen)
        }
        if let window = NSApp.keyWindow {
            panel.beginSheetModal(for: window, completionHandler: finish)
        } else {
            finish(panel.runModal())
        }
    }

    private func startStillExport(to url: URL, format: StillFileFormat) {
        guard let p = player else { return }
        // Writing into a CineFS volume would go back through the virtual filesystem.
        let path = url.deletingLastPathComponent().standardizedFileURL.path + "/"
        if MountManager.shared.mounts.contains(where: { path.hasPrefix(URL(fileURLWithPath: $0.summary.mountPoint).standardizedFileURL.path + "/") }) {
            showStill(.failed("Choose a folder outside the CineFS volume."))
            return
        }
        let ctx = Unmanaged.passRetained(StillRequest(controller: self, url: url)).toOpaque()
        let started = url.path.withCString { cinefs_player_export_still(p, $0, format.rawValue, stillDoneCallback, ctx) }
        guard started != 0 else {
            Unmanaged<StillRequest>.fromOpaque(ctx).release()
            showStill(.failed("Could not start the export."))
            return
        }
        showStill(.saving)
        cineLog("INFO", "UI: export frame \(cinefs_player_shown_frame(p)) -> '\(url.path)'")
    }

    fileprivate func stillFinished(url: URL, ok: Bool, width: UInt32, height: UInt32, error: String) {
        if ok {
            cineLog("INFO", "UI: frame saved to '\(url.path)' (\(width)x\(height))")
            showStill(.saved(url))
        } else {
            cineLog("WARN", "UI: frame export to '\(url.path)' failed: \(error)")
            showStill(.failed(error))
        }
    }

    /// Shows `status`; a result fades out after a few seconds (an error stays longer).
    private func showStill(_ status: StillStatus) {
        stillClear?.cancel()
        withAnimation(.easeOut(duration: 0.15)) { still = status }
        guard status != .saving else { return }
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                withAnimation(.easeOut(duration: 0.3)) { self?.still = nil }
            }
        }
        stillClear = work
        let delay: Double
        if case .failed = status { delay = 10 } else { delay = 5 }
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }
}

/// Transport bar button for "Export Frame…" (⇧⌘S) with the status of the last export.
struct StillExportButton: View {
    @ObservedObject var c: PlayerController

    var body: some View {
        HStack(spacing: 6) {
            switch c.still {
            case .saving:
                ProgressView().controlSize(.mini)
                Text("Saving frame…")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            case .saved(let url):
                Button {
                    NSWorkspace.shared.activateFileViewerSelecting([url])
                } label: {
                    Label("Saved", systemImage: "checkmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.green)
                }
                .buttonStyle(.borderless)
                .help("Show \(url.lastPathComponent) in Finder")
            case .failed(let message):
                Label("Export failed", systemImage: "exclamationmark.triangle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(.red)
                    .help(message)
            case nil:
                EmptyView()
            }
            Button { c.exportFrame() } label: {
                Image(systemName: "camera").frame(width: 18)
            }
            .buttonStyle(.borderless)
            .keyboardShortcut("s", modifiers: [.command, .shift])
            .disabled(c.isSavingStill || c.loading || c.error != nil)
            .help("Export Frame… (⇧⌘S)")
        }
    }
}
