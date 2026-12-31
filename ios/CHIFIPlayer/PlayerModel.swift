import AVFoundation
import Combine
import Foundation
import MediaPlayer
import Security
import UIKit

struct AlbumGroup: Hashable {
    var artist: String
    var album: String
}

struct FolderNode: Identifiable, Hashable {
    var name: String
    var path: String
    var children: [FolderNode]
    var trackCount: Int
    var id: String { path }
}

struct SavedPlaylist: Codable, Identifiable, Hashable {
    var id: String
    var name: String
    var trackIds: [String]
}

@MainActor
final class PlaybackState: ObservableObject {
    @Published var status = PlayerStatus.empty
    @Published var lyrics: [LyricLine] = []
    @Published var coverImage: UIImage?
    @Published var queueIndexes: [Int] = []
}

/// Only the current-track marker. Library rows observe this small object
/// instead of the frequent playback-position updates.
@MainActor
final class CurrentTrackMarker: ObservableObject {
    @Published var key = ""
}

@MainActor
final class PlayerModel: ObservableObject {
    static let maxDacRate: UInt32 = 384_000
    static let standardRates: [UInt32] = [
        44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
    ]

    @Published var host = UserDefaults.standard.string(forKey: "nas.host") ?? ""
    @Published var share = UserDefaults.standard.string(forKey: "nas.share") ?? "Music"
    @Published var user = UserDefaults.standard.string(forKey: "nas.user") ?? ""
    @Published var password = ""
    @Published var root = UserDefaults.standard.string(forKey: "nas.root") ?? ""
    @Published var connected = false
    @Published var sources: [NasSource] = PlayerModel.loadSources()
    @Published var folder = ""
    @Published var items: [DirItem] = []
    @Published var tracks: [LibraryTrack] = []
    @Published var folderTree: [FolderNode] = []
    let playback = PlaybackState()
    @Published var artistNames: [String] = []
    @Published var albumGroups: [AlbumGroup] = []
    @Published var artistCounts: [String: Int] = [:]
    private var folderDirect: [String: [Int]] = [:]
    private var folderAll: [String: [Int]] = [:]
    private var artistIndexes: [String: [Int]] = [:]
    private var albumIndexes: [String: [Int]] = [:]
    @Published var volume: Float = UserDefaults.standard.object(forKey: "player.volume") as? Float ?? 0.85
    @Published var eqOn = UserDefaults.standard.bool(forKey: "player.eqOn")
    @Published var eqGains: [Float] = PlayerModel.loadEqGains()
    @Published var replayGain = UserDefaults.standard.bool(forKey: "player.replayGain")
    @Published var followRate: Bool = {
        let defaults = UserDefaults.standard
        for key in ["player.followRate", "dac.followSource", "output.followRate"] {
            if defaults.object(forKey: key) != nil {
                return defaults.bool(forKey: key)
            }
        }
        return true
    }()
    @Published var dacFixedRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.fixedRate")
        return stored > 0 ? UInt32(stored) : 48_000
    }()
    @Published var dacMaxRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.maxRate")
        return stored > 0 ? min(UInt32(stored), PlayerModel.maxDacRate) : PlayerModel.maxDacRate
    }()
    @Published var outputDeviceName = "系统输出"
    @Published var outputPortLabel = "未连接"
    @Published var usbAudioConnected = false
    @Published var sessionRate: UInt32 = 48_000
    @Published var requestedRate: UInt32 = 48_000
    /// Host/share/path of the loaded track. Kept separate from the playback
    /// position so large library rows do not
    /// redraw for every refresh tick.
    let currentTrack = CurrentTrackMarker()
    @Published var shuffle = UserDefaults.standard.bool(forKey: "player.shuffle")
    @Published var repeatMode = UserDefaults.standard.object(forKey: "player.repeat") as? Int ?? 1
    @Published var favorites: Set<String> = Set(UserDefaults.standard.stringArray(forKey: "player.favorites") ?? [])
    @Published var recentIds: [String] = UserDefaults.standard.stringArray(forKey: "player.recent") ?? []
    @Published var ratings: [String: Int] = PlayerModel.loadRatings()
    @Published var playlists: [SavedPlaylist] = PlayerModel.loadPlaylists()
    @Published var lyricsSource = LyricsSource(rawValue: UserDefaults.standard.string(forKey: "player.lyricsSource") ?? "") ?? .auto
    @Published var lyricsFontSize = PlayerModel.loadLyricsFontSize()
    @Published var lyricsOffsets: [String: Double] = PlayerModel.loadLyricsOffsets()
    @Published var profiles: [ListenProfile] = PlayerModel.loadProfiles()
    @Published var profileName = ""
    @Published var sleepMinutes = 0
    @Published var sleepEndOfTrack = false
    @Published var sleepDeadline: Date?
    @Published var errorText = ""
    @Published var statusText = ""
    @Published var busy = false
    @Published var scanning = false
    /// True while a track load or skip is in flight. Connect and scan stay
    /// disabled for that interval without sharing the load lock. No view
    /// displays this flag, so changing it must not invalidate a large library.
    private var trackLoading = false

    private let engineQueue = DispatchQueue(label: "studio.chifi.engine")
    private let audio = AudioOutput()
    private let commandEpoch = CommandEpoch()
    private var timer: Timer?
    private var refreshing = false
    private var lastCoverPath = ""
    private var lastSavedPlaybackPath = ""
    private var lastSavedPlaybackAt = Date.distantPast
    private var lastNowPlayingKey = ""
    private var lastNowPlayingAt = Date.distantPast
    private var scanTask: UIBackgroundTaskIdentifier = .invalid
    private var applyingRoute = false
    /// Last output request actually applied to the audio engine. Recomputing
    /// the same request every refresh must not call setPreferredSampleRate or
    /// mute/unmute the mixer again.
    private var lastAppliedOutputRequest: UInt32?
    private var lastAppliedOutputRoute: String?
    /// Generation of the latest queued rate operation; an older completion
    /// must not unmute or report a failure over a newer one.
    private var rateOpGeneration: UInt64 = 0
    /// Generation of the latest mixer mute; only the newest rate switch that
    /// muted the mixer is allowed to unmute it.
    private var muteGeneration: UInt64 = 0
    /// PCM rate of the track we intend to play. Recovery uses this, not a
    /// possibly stale status snapshot from the previous track.
    private var intendedPcmRate: UInt32 = 0
    /// Playback holds, interruption, and retry budget. Reopen and resume
    /// decisions go through this gate instead of separate pause flags.
    private var gate = PlaybackGate()
    /// Track loads and skips use their own lock. Connect and scan keep `busy`.
    private var trackLoad = TrackLoadLock()
    /// Selected library index waiting for output to open.
    private var pendingPlay = PendingTrackStart()
    /// The queue that produced the pending library start, so a retry after an
    /// unplug or interruption keeps the original album/playlist order.
    private var pendingQueueStart: (indexes: [Int], start: Int)?
    /// A restored pause position must be applied once; manually starting
    /// another track before the NAS connect completes also cancels it.
    private var didRestoreLastPlayback = false
    private var routeObserver: NSObjectProtocol?
    private var configObserver: NSObjectProtocol?
    private var interruptionObserver: NSObjectProtocol?

    init() {
        // The previous release offered only 44.1–192 kHz, so an existing
        // 192 kHz cap is the old default rather than a deliberate ceiling.
        // Raise it once; later user choices (including 192) are preserved.
        if !UserDefaults.standard.bool(forKey: "dac.maxRate384Migrated") {
            UserDefaults.standard.set(true, forKey: "dac.maxRate384Migrated")
            if dacMaxRate == 192_000 {
                dacMaxRate = Self.maxDacRate
                UserDefaults.standard.set(Int(dacMaxRate), forKey: "dac.maxRate")
            }
        }
        if sources.isEmpty, !host.isEmpty, !share.isEmpty {
            sources = [NasSource(host: host, share: share, user: user, root: root)]
        }
        configureSession()
        configureRemoteCommands()
        observeRouteChanges()
        syncRoute()
        DispatchQueue.main.async { [weak self] in
            self?.reopenOutput()
        }
        let volume = volume
        let follow = followRate
        let shuffle = shuffle
        let repeatMode = repeatMode
        let eqOn = eqOn
        let eqGains = eqGains
        let replayGain = replayGain
        engineQueue.async {
            chifi_set_volume(volume)
            chifi_set_follow_source_rate(follow)
            chifi_set_shuffle(shuffle)
            chifi_set_repeat(UInt32(repeatMode))
            chifi_set_replaygain(replayGain)
            eqGains.withUnsafeBufferPointer { buffer in
                chifi_set_eq(eqOn, buffer.baseAddress)
            }
            PlayerModel.rememberSavedSources()
            if let json = PlayerModel.loadLibraryJSON() {
                let restored = Engine.restoreLibrary(json)
                Task { @MainActor in
                    if restored == "ok", let decoded: [LibraryTrack] = Engine.decodeList(json) {
                        self.applyTracks(decoded)
                        self.statusText = "已恢复 \(decoded.count) 首"
                    }
                    self.reconnectSavedSources()
                }
            } else {
                Task { @MainActor in
                    self.reconnectSavedSources()
                }
            }
        }
        // The rich library views are much heavier than the single-screen
        // player. Five state updates per second keep the progress/lyrics
        // responsive without continuously driving the whole interface.
        timer = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refresh()
            }
        }
    }

    deinit {
        if let routeObserver {
            NotificationCenter.default.removeObserver(routeObserver)
        }
        if let configObserver {
            NotificationCenter.default.removeObserver(configObserver)
        }
        if let interruptionObserver {
            NotificationCenter.default.removeObserver(interruptionObserver)
        }
    }

    func connect() {
        guard !trackLoad.inFlight else { return }
        busy = true
        errorText = ""
        statusText = ""
        let host = host, share = share, user = user, password = password, root = root
        engineQueue.async {
            let result = Engine.connect(host: host, share: share, user: user, password: password, root: root)
            let listed = result == "ok" ? Engine.list("") : ""
            Task { @MainActor in
                self.busy = false
                if result == "ok" {
                    self.connected = true
                    self.saveSettings()
                    self.rememberCurrentSource()
                    self.folder = ""
                    if let decoded: [DirItem] = Engine.decodeList(listed) {
                        self.items = decoded
                    } else {
                        self.errorText = listed
                    }
                    let libraryJSON = Engine.library()
                    if let decoded: [LibraryTrack] = Engine.decodeList(libraryJSON) {
                        self.applyTracks(decoded)
                        Self.saveLibraryJSON(libraryJSON)
                    }
                    self.restoreLastPlayback()
                } else {
                    self.connected = false
                    self.errorText = result
                }
            }
        }
    }

    func browse(_ path: String) {
        folder = path
        engineQueue.async {
            let json = Engine.list(path)
            Task { @MainActor in
                if let decoded: [DirItem] = Engine.decodeList(json) {
                    self.items = decoded
                    self.errorText = ""
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func scanCurrentFolder() {
        guard !trackLoad.inFlight else { return }
        busy = true
        scanning = true
        errorText = ""
        statusText = "正在导入…"
        let folder = folder
        scanTask = UIApplication.shared.beginBackgroundTask(withName: "library-scan") { [weak self] in
            chifi_scan_cancel()
            Task { @MainActor in
                self?.endScanTask()
            }
        }
        let previousCount = tracks.count
        engineQueue.async {
            let json = Engine.scan(folder)
            var folders: UInt32 = 0
            var tracks: UInt32 = 0
            var skipped: UInt32 = 0
            let finished = chifi_scan_progress(&folders, &tracks, &skipped)
            Task { @MainActor in
                self.busy = false
                self.scanning = false
                self.endScanTask()
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.applyTracks(decoded)
                    Self.saveLibraryJSON(json)
                    if decoded.isEmpty {
                        self.errorText = "这个文件夹里没有可播放的曲目"
                        self.statusText = previousCount > 0 ? "曲库仍是 \(previousCount) 首" : ""
                    } else {
                        self.errorText = ""
                        let added = max(0, decoded.count - previousCount)
                        var text = added > 0
                            ? "已导入，新增 \(added) 首，曲库共 \(decoded.count) 首"
                            : "没有新增曲目，曲库共 \(decoded.count) 首"
                        if skipped > 0 {
                            text += "，跳过 \(skipped) 个读不了的文件或文件夹"
                        }
                        if !finished {
                            text += "。导入被中断，可以再导入一次"
                        }
                        self.statusText = text
                    }
                } else {
                    self.errorText = json
                    self.statusText = previousCount > 0 ? "曲库仍是 \(previousCount) 首" : ""
                }
            }
        }
    }

    func refreshFolder(_ libraryPath: String) {
        guard !trackLoad.inFlight else { return }
        let indexes = indexes(inFolder: libraryPath)
        guard let first = indexes.first, tracks.indices.contains(first) else {
            errorText = "这个文件夹里没有曲目"
            return
        }
        let track = tracks[first]
        var folder = libraryPath
        let prefix = [track.sourceHost, track.sourceShare].filter { !$0.isEmpty }.joined(separator: " · ")
        if !prefix.isEmpty {
            if folder == prefix {
                folder = ""
            } else if folder.hasPrefix(prefix + "/") {
                folder = String(folder.dropFirst(prefix.count + 1))
            }
        }
        busy = true
        scanning = true
        errorText = ""
        statusText = "正在刷新文件夹…"
        scanTask = UIApplication.shared.beginBackgroundTask(withName: "library-refresh") { [weak self] in
            chifi_scan_cancel()
            Task { @MainActor in
                self?.endScanTask()
            }
        }
        let previousCount = tracks.count
        let host = track.sourceHost
        let share = track.sourceShare
        engineQueue.async {
            let json = Engine.refreshFolder(folder, host: host, share: share)
            var folders: UInt32 = 0
            var found: UInt32 = 0
            var skipped: UInt32 = 0
            let finished = chifi_scan_progress(&folders, &found, &skipped)
            Task { @MainActor in
                self.busy = false
                self.scanning = false
                self.endScanTask()
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.applyTracks(decoded)
                    Self.saveLibraryJSON(json)
                    let delta = decoded.count - previousCount
                    var text = "已刷新，曲库共 \(decoded.count) 首"
                    if delta > 0 {
                        text = "已刷新，新增 \(delta) 首，曲库共 \(decoded.count) 首"
                    } else if delta < 0 {
                        text = "已刷新，移除 \(-delta) 首，曲库共 \(decoded.count) 首"
                    }
                    if skipped > 0 {
                        text += "，跳过 \(skipped) 个读不了的文件或文件夹"
                    }
                    if !finished {
                        text += "。刷新被中断，没有删掉未扫到的曲目"
                    }
                    self.statusText = text
                    self.errorText = ""
                } else {
                    self.errorText = json.contains("尚未连接") ? "先连接这个文件夹所在的 NAS" : json
                    self.statusText = previousCount > 0 ? "曲库仍是 \(previousCount) 首" : ""
                }
            }
        }
    }

    private func endScanTask() {
        if scanTask != .invalid {
            UIApplication.shared.endBackgroundTask(scanTask)
            scanTask = .invalid
        }
    }

    func play(_ index: Int) {
        playQueue([index], start: 0)
    }

    func playQueue(_ indexes: [Int], start: Int, resumeAt: Double? = nil) {
        guard !indexes.isEmpty, start >= 0, start < indexes.count else { return }
        guard !busy else {
            errorText = "正在扫描或连接，请稍候"
            return
        }
        guard gate.userStartedPlay() else {
            errorText = "通话或系统占用音频时无法开始播放"
            return
        }
        if resumeAt == nil {
            // Manual playback wins over the automatic last-session restore.
            didRestoreLastPlayback = true
        }
        let trackIndex = indexes[start]
        if tracks.indices.contains(trackIndex) {
            let track = tracks[trackIndex]
            pendingPlay.select(
                index: trackIndex,
                path: track.path,
                trackId: track.trackId,
                cueStart: track.cueStart
            )
        } else {
            pendingPlay.clear()
        }
        pendingQueueStart = (indexes, start)
        let load = beginTrackLoad()
        if !errorText.isEmpty {
            errorText = ""
        }
        engineQueue.async {
            let prepared = Engine.prepare(trackIndex)
            Task { @MainActor in
                guard self.trackLoad.token == load else { return }
                let pcm = (Engine.decodeList(prepared) as PrepareInfo?)?.pcmRate ?? 0
                self.intendedPcmRate = pcm
                guard self.gate.wantsPlayback else {
                    self.finishTrackLoad(load)
                    return
                }
                guard self.reopenOutput(restartCurrent: false),
                      self.gate.allowsDecoderResume(outputOpened: self.audio.isRunning) else {
                    self.finishTrackLoad(load)
                    if self.gate.phase == .starting, self.errorText.isEmpty {
                        self.errorText = "无法重新打开音频输出"
                    }
                    return
                }
                let epoch = self.commandEpoch.current()
                self.engineQueue.async {
                    let result = Engine.playQueue(indexes, start: start)
                    let queueJSON = Engine.queue()
                    if self.commandEpoch.current() != epoch {
                        chifi_pause()
                    }
                    let lyricJSON = Engine.lyrics()
                    let decoderPlaying = chifi_is_playing()
                    Task { @MainActor in
                        guard self.finishTrackLoad(load) else { return }
                        if result != "ok" {
                            self.errorText = result
                            self.gate.playFailed()
                            self.pendingPlay.clear()
                            self.pendingQueueStart = nil
                        } else if let resumeAt {
                            // Restoring the last session: the queue must be
                            // started before seeking. The old two-stage start
                            // otherwise let the seek run on the previous buffer.
                            self.pausePlayback(userInitiated: true)
                            self.engineQueue.async {
                                _ = Engine.seek(max(0, resumeAt))
                                chifi_pause()
                            }
                        } else if self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning {
                            self.gate.markPlaying()
                            self.playback.status.playing = true
                            self.pendingPlay.clear()
                            self.pendingQueueStart = nil
                        } else {
                            self.enqueuePause()
                            self.playback.status.playing = false
                        }
                        self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? indexes
                        self.playback.lyrics = Engine.decodeList(lyricJSON) ?? []
                        self.refresh()
                        self.loadLyricsAndCover()
                    }
                }
            }
        }
    }

    func togglePlay() {
        if gate.phase == .playing || playback.status.playing {
            pausePlayback(userInitiated: true)
        } else if trackLoad.inFlight {
            // The play button still shows Play while a start is loading.
            // A second tap must not cancel that start. Pause is a separate command.
            return
        } else if pendingPlay.isPending {
            // A library start that never opened stays pending across a failed
            // reopen, an unplug, or an interruption. Play retries that track.
            retryPendingLibraryStart()
        } else if gate.phase == .starting {
            // A failed reopen leaves the gate starting after the load ends.
            _ = gate.userStartedPlay()
            finishPendingPlayback()
        } else if playback.status.title.isEmpty {
            if !tracks.isEmpty { playQueue(Array(tracks.indices), start: 0) }
        } else {
            resumePlayback()
        }
    }

    func next() {
        skipTrack { Engine.next() }
    }

    func previous() {
        skipTrack { Engine.previous() }
    }

    func seek(_ secs: Double) {
        let keepPaused = gate.seekKeepsPause()
        let epoch = commandEpoch.current()
        engineQueue.async {
            _ = Engine.seek(secs)
            if keepPaused || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            Task { @MainActor in
                if self.gate.seekKeepsPause() {
                    self.enqueuePause()
                    self.playback.status.playing = false
                }
            }
        }
    }

    func seekBy(_ delta: Double) {
        let next = max(0, playback.status.positionSecs + delta)
        seek(next)
    }

    func playNext(_ index: Int) {
        engineQueue.async {
            _ = Engine.queuePlayNext(index)
            let queueJSON = Engine.queue()
            Task { @MainActor in
                self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? []
                self.statusText = "已设为下一首播放"
            }
        }
    }

    func appendQueue(_ index: Int) {
        engineQueue.async {
            _ = Engine.queueAppend(index)
            let queueJSON = Engine.queue()
            Task { @MainActor in
                self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? []
                self.statusText = "已加入队列"
            }
        }
    }

    func removeQueue(at pos: Int) {
        engineQueue.async {
            _ = Engine.queueRemove(pos)
            let queueJSON = Engine.queue()
            Task { @MainActor in
                self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? []
                self.refresh()
            }
        }
    }

    func clearQueue() {
        engineQueue.async {
            Engine.queueClear()
            Task { @MainActor in
                self.playback.queueIndexes = []
                self.refresh()
            }
        }
    }

    func removeTracks(_ indexes: [Int]) {
        guard !indexes.isEmpty else { return }
        engineQueue.async {
            let json = Engine.removeTracks(indexes)
            Task { @MainActor in
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.applyTracks(decoded)
                    Self.saveLibraryJSON(json)
                    self.statusText = "已从曲库移除 \(indexes.count) 首，文件未删除"
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func removeFolder(_ path: String) {
        removeTracks(indexes(inFolder: path))
    }

    func queueFolder(_ path: String) {
        for index in indexes(inFolder: path) {
            appendQueue(index)
        }
        statusText = "已加入播放队列：\(indexes(inFolder: path).count) 首"
    }

    func updateTracksMeta(_ indexes: [Int], title: String, artist: String, album: String) {
        guard !indexes.isEmpty else { return }
        engineQueue.async {
            let json = Engine.updateTracksMeta(indexes, title: title, artist: artist, album: album)
            Task { @MainActor in
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.applyTracks(decoded)
                    Self.saveLibraryJSON(json)
                    self.statusText = "已修改 \(indexes.count) 首的播放列表信息"
                    self.errorText = ""
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func rating(for track: LibraryTrack) -> Int {
        ratings[track.id] ?? ratings[track.legacyId] ?? 0
    }

    func setRating(_ track: LibraryTrack, stars: Int) {
        let value = min(5, max(0, stars))
        if value == 0 {
            ratings.removeValue(forKey: track.id)
            ratings.removeValue(forKey: track.legacyId)
        } else {
            ratings[track.id] = value
        }
        Self.saveRatings(ratings)
    }

    func setAlbumRating(artist: String, album: String, stars: Int) {
        let indexes = indexes(album: album, artist: artist)
        for index in indexes where tracks.indices.contains(index) {
            setRating(tracks[index], stars: stars)
        }
        statusText = "已将专辑设为 \(stars) 星（\(indexes.count) 首）"
    }

    var ratedIndexes: [Int] {
        tracks.indices.filter { rating(for: tracks[$0]) >= 4 }
    }

    func playlistIndexes(_ playlist: SavedPlaylist) -> [Int] {
        playlist.trackIds.compactMap { id in
            tracks.firstIndex { $0.id == id || $0.legacyId == id }
        }
    }

    func savePlaylist(name: String, indexes: [Int]) {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else {
            errorText = "先写一个播放列表名称"
            return
        }
        let ids = indexes.compactMap { tracks.indices.contains($0) ? tracks[$0].id : nil }
        guard !ids.isEmpty else {
            errorText = "当前没有曲目，未保存"
            return
        }
        if let index = playlists.firstIndex(where: { $0.name == title }) {
            playlists[index].trackIds = ids
        } else {
            playlists.append(SavedPlaylist(id: UUID().uuidString, name: title, trackIds: ids))
        }
        Self.savePlaylists(playlists)
        statusText = "已保存 \(title)（\(ids.count) 首）"
        errorText = ""
    }

    func deletePlaylist(_ playlist: SavedPlaylist) {
        playlists.removeAll { $0.id == playlist.id }
        Self.savePlaylists(playlists)
    }

    func openPlaylistText(_ text: String, name: String, baseFolder: String) {
        let parsed = PlaylistFile.parse(text, baseFolder: baseFolder)
        var indexes: [Int] = []
        var missing = 0
        for path in parsed.paths {
            if let index = matchPlaylistPath(path) {
                indexes.append(index)
            } else {
                missing += 1
            }
        }
        guard !indexes.isEmpty else {
            errorText = "没有可播放的曲目（缺失 \(missing)，网络 \(parsed.remote)）"
            return
        }
        savePlaylist(name: name, indexes: indexes)
        playQueue(indexes, start: 0)
        statusText = "已打开 \(name)：\(indexes.count) 首（缺失 \(missing)，网络 \(parsed.remote)）"
        errorText = ""
    }

    func openNasPlaylist(_ path: String) {
        engineQueue.async {
            let text = Engine.readText(path)
            Task { @MainActor in
                if text.hasPrefix("error:") {
                    self.errorText = text
                    return
                }
                let name = path.split(separator: "/").last.map(String.init) ?? "playlist.m3u8"
                let base = path.split(separator: "/").dropLast().joined(separator: "/")
                self.openPlaylistText(text, name: name, baseFolder: base)
            }
        }
    }

    func importPlaylistFile(_ url: URL) {
        let accessed = url.startAccessingSecurityScopedResource()
        defer {
            if accessed { url.stopAccessingSecurityScopedResource() }
        }
        guard let data = try? Data(contentsOf: url) else {
            errorText = "无法读取播放列表"
            return
        }
        openPlaylistText(PlaylistFile.decode(data), name: url.lastPathComponent, baseFolder: "")
    }

    func exportPlaylistText(indexes: [Int]) -> String {
        PlaylistFile.write(tracks: indexes.compactMap { tracks.indices.contains($0) ? tracks[$0] : nil })
    }

    func exportPlaylistURL(name: String, indexes: [Int]) -> URL? {
        let tracks = indexes.compactMap { self.tracks.indices.contains($0) ? self.tracks[$0] : nil }
        guard !tracks.isEmpty else {
            errorText = "当前没有曲目，未保存"
            return nil
        }
        let stem = sanitizedPlaylistName(name)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(stem).m3u8")
        do {
            try PlaylistFile.write(tracks: tracks).write(to: url, atomically: true, encoding: .utf8)
            statusText = "已导出 \(stem).m3u8（\(tracks.count) 首）"
            errorText = ""
            return url
        } catch {
            errorText = "无法写入播放列表"
            return nil
        }
    }

    func playingTrack() -> LibraryTrack? {
        tracks.first {
            $0.path == playback.status.path
                && $0.sourceHost == (playback.status.host ?? "")
                && $0.sourceShare == (playback.status.share ?? "")
        } ?? tracks.first { $0.path == playback.status.path }
    }

    var currentLyricsOffset: Double {
        guard let track = playingTrack() else { return 0 }
        return lyricsOffsets[track.id] ?? lyricsOffsets[track.legacyId] ?? 0
    }

    func nudgeLyricsOffset(_ delta: Double) {
        guard let track = playingTrack() else { return }
        let next = min(30, max(-30, currentLyricsOffset + delta))
        if abs(next) < 0.001 {
            lyricsOffsets.removeValue(forKey: track.id)
            lyricsOffsets.removeValue(forKey: track.legacyId)
        } else {
            lyricsOffsets[track.id] = next
        }
        Self.saveLyricsOffsets(lyricsOffsets)
    }

    func resetLyricsOffset() {
        guard let track = playingTrack() else { return }
        lyricsOffsets.removeValue(forKey: track.id)
        lyricsOffsets.removeValue(forKey: track.legacyId)
        Self.saveLyricsOffsets(lyricsOffsets)
    }

    func changeLyricsFont(_ delta: Double) {
        lyricsFontSize = min(36, max(12, lyricsFontSize + delta))
        UserDefaults.standard.set(lyricsFontSize, forKey: "player.lyricsFontSize")
    }

    func applyLyricsFont() {
        lyricsFontSize = min(36, max(12, lyricsFontSize))
        UserDefaults.standard.set(lyricsFontSize, forKey: "player.lyricsFontSize")
    }

    private func sanitizedPlaylistName(_ name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleaned = trimmed.replacingOccurrences(of: "/", with: "-")
            .replacingOccurrences(of: ":", with: "-")
        return cleaned.isEmpty ? "playlist" : cleaned
    }

    func applyAlbumMetadata(artist: String, album: String, hit: AlbumHit, remoteTracks: [AlbumTrackMeta]) {
        let indexes = indexes(album: album, artist: artist)
        guard !indexes.isEmpty else {
            errorText = "这个文件夹里没有曲目"
            return
        }
        let titles = indexes.map { tracks.indices.contains($0) ? tracks[$0].title : "" }
        engineQueue.async {
            var json = Engine.library()
            for (offset, index) in indexes.enumerated() {
                let remote: AlbumTrackMeta?
                if offset < remoteTracks.count {
                    remote = remoteTracks[offset]
                } else {
                    remote = remoteTracks.first { titles[offset].localizedCaseInsensitiveContains($0.title) }
                }
                json = Engine.updateTracksMeta(
                    [index],
                    title: remote?.title ?? "",
                    artist: (remote?.artist.isEmpty == false ? remote?.artist : nil) ?? hit.artist,
                    album: hit.album
                )
            }
            Task { @MainActor in
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.applyTracks(decoded)
                    Self.saveLibraryJSON(json)
                    self.statusText = "已更新播放列表 \(indexes.count) 首，音频文件未改动"
                    self.errorText = ""
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func libraryFolderPath(for track: LibraryTrack) -> String {
        let multiSource = Self.sourceCount(tracks) > 1
        return Self.parentPath(Self.libraryPath(track, multiSource: multiSource))
    }

    func searchLyrics(title: String, artist: String, source: LyricsSource) {
        lyricsSource = source
        UserDefaults.standard.set(source.rawValue, forKey: "player.lyricsSource")
        let album = playback.status.album
        let duration = playback.status.durationSecs
        let path = playback.status.path
        Task {
            let lines = await LyricsLookup.fetch(title: title, artist: artist, album: album, duration: duration, source: source)
            await MainActor.run {
                guard self.playback.status.path == path else { return }
                if lines.isEmpty {
                    self.statusText = "没有找到歌词"
                } else {
                    self.playback.lyrics = lines
                    self.statusText = "已用 \(source.title) 的歌词"
                }
            }
        }
    }

    private func matchPlaylistPath(_ raw: String) -> Int? {
        let needle = raw.replacingOccurrences(of: "\\", with: "/").trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if let index = tracks.firstIndex(where: { track in
            let path = track.path.replacingOccurrences(of: "\\", with: "/")
            return path == needle
                || needle.hasSuffix("/" + path)
                || path.hasSuffix("/" + needle)
                || needle.hasSuffix(path)
        }) {
            return index
        }
        let name = needle.split(separator: "/").last.map(String.init)?.lowercased() ?? ""
        let matches = tracks.indices.filter { tracks[$0].path.split(separator: "/").last.map(String.init)?.lowercased() == name }
        return matches.count == 1 ? matches[0] : nil
    }

    func applyVolume() {
        let volume = volume
        UserDefaults.standard.set(volume, forKey: "player.volume")
        engineQueue.async { chifi_set_volume(volume) }
    }

    /// Live slider feedback while dragging. The published `volume` value is
    /// committed only when the gesture ends, so dragging does not invalidate
    /// every screen that observes the library model.
    func previewVolume(_ value: Float) {
        let clamped = min(1, max(0, value))
        engineQueue.async { chifi_set_volume(clamped) }
    }

    func applyEq() {
        let enabled = eqOn
        let gains = eqGains
        UserDefaults.standard.set(enabled, forKey: "player.eqOn")
        UserDefaults.standard.set(gains.map { Double($0) }, forKey: "player.eqGains")
        engineQueue.async {
            gains.withUnsafeBufferPointer { buffer in
                chifi_set_eq(enabled, buffer.baseAddress)
            }
        }
    }

    func applyReplayGain() {
        let enabled = replayGain
        UserDefaults.standard.set(enabled, forKey: "player.replayGain")
        engineQueue.async { chifi_set_replaygain(enabled) }
    }

    func applyDacSettings() {
        if dacFixedRate > dacMaxRate {
            dacFixedRate = dacMaxRate
        }
        saveDacSettings()
        gate.resetRetries()
        reopenOutput()
        let follow = followRate
        engineQueue.async { chifi_set_follow_source_rate(follow) }
    }

    func applyShuffle() {
        let enabled = shuffle
        UserDefaults.standard.set(enabled, forKey: "player.shuffle")
        engineQueue.async { chifi_set_shuffle(enabled) }
    }

    func cycleRepeat() {
        repeatMode = (repeatMode + 1) % 3
        let mode = repeatMode
        UserDefaults.standard.set(mode, forKey: "player.repeat")
        engineQueue.async { chifi_set_repeat(UInt32(mode)) }
    }

    func toggleFavorite(_ track: LibraryTrack) {
        if isFavorite(track) {
            favorites.remove(track.id)
            favorites.remove(track.legacyId)
        } else {
            favorites.insert(track.id)
        }
        UserDefaults.standard.set(Array(favorites), forKey: "player.favorites")
    }

    func isFavorite(_ track: LibraryTrack) -> Bool {
        favorites.contains(track.id) || favorites.contains(track.legacyId)
    }

    func toggleAlbumFavorite(artist: String, album: String) {
        let indexes = indexes(album: album, artist: artist)
        let allFavorite = !indexes.isEmpty && indexes.allSatisfy { isFavorite(tracks[$0]) }
        for index in indexes {
            let track = tracks[index]
            if allFavorite {
                favorites.remove(track.id)
                favorites.remove(track.legacyId)
            } else {
                favorites.insert(track.id)
            }
        }
        UserDefaults.standard.set(Array(favorites), forKey: "player.favorites")
        statusText = allFavorite ? "已取消整张专辑最爱" : "已将整张专辑加入最爱"
    }

    var recentIndexes: [Int] {
        recentIds.compactMap { id in
            tracks.firstIndex { $0.id == id || $0.legacyId == id }
        }
    }

    func applyEqPreset(_ name: String) {
        eqOn = true
        eqGains = Self.eqPreset(name)
        applyEq()
    }

    func saveProfile() {
        let name = profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else {
            errorText = "先写一个配置名称"
            return
        }
        let profile = ListenProfile(
            name: name,
            volume: volume,
            eqOn: eqOn,
            eqGains: eqGains,
            replayGain: replayGain
        )
        if let index = profiles.firstIndex(where: { $0.name == name }) {
            profiles[index] = profile
        } else if profiles.count >= 24 {
            errorText = "配置已有 24 个，先删掉一个"
            return
        } else {
            profiles.append(profile)
        }
        Self.saveProfiles(profiles)
        statusText = "已保存配置 \(name)"
        errorText = ""
    }

    func applyProfile(_ profile: ListenProfile) {
        volume = profile.volume
        eqOn = profile.eqOn
        eqGains = profile.eqGains.count == 10 ? profile.eqGains : Array(repeating: 0, count: 10)
        replayGain = profile.replayGain
        applyVolume()
        applyEq()
        applyReplayGain()
        statusText = "已用配置 \(profile.name)"
    }

    func deleteProfile(_ profile: ListenProfile) {
        profiles.removeAll { $0.id == profile.id }
        Self.saveProfiles(profiles)
    }

    func setSleep(minutes: Int) {
        sleepEndOfTrack = false
        sleepMinutes = minutes
        engineQueue.async { chifi_set_sleep_end_track(false) }
        if minutes <= 0 {
            sleepDeadline = nil
            statusText = "已取消睡眠定时"
        } else {
            sleepDeadline = Date().addingTimeInterval(TimeInterval(minutes * 60))
            statusText = "将在 \(minutes) 分钟后暂停"
        }
    }

    func setSleepEndOfTrack() {
        sleepMinutes = 0
        sleepDeadline = nil
        sleepEndOfTrack = true
        statusText = "本曲结束后暂停"
        engineQueue.async { chifi_set_sleep_end_track(true) }
    }

    func cancelSleep() {
        setSleep(minutes: 0)
        sleepEndOfTrack = false
    }

    func indexes(inFolder path: String) -> [Int] {
        folderAll[path] ?? []
    }

    func indexes(directInFolder path: String) -> [Int] {
        folderDirect[path] ?? []
    }

    func indexes(artist: String) -> [Int] {
        artistIndexes[artist] ?? []
    }

    func indexes(album: String, artist: String) -> [Int] {
        albumIndexes[artist + "\u{1e}" + album] ?? []
    }

    var favoriteIndexes: [Int] {
        tracks.indices.filter { isFavorite(tracks[$0]) }
    }

    func searchIndexes(_ query: String) -> [Int] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !needle.isEmpty else { return Array(tracks.indices) }
        return tracks.indices.filter { index in
            let track = tracks[index]
            return track.title.localizedCaseInsensitiveContains(needle)
                || track.artist.localizedCaseInsensitiveContains(needle)
                || track.album.localizedCaseInsensitiveContains(needle)
                || track.path.localizedCaseInsensitiveContains(needle)
                || track.sourceHost.localizedCaseInsensitiveContains(needle)
                || track.sourceShare.localizedCaseInsensitiveContains(needle)
        }
    }

    static func displayArtist(_ track: LibraryTrack) -> String {
        track.artist.isEmpty ? "未知艺术家" : track.artist
    }

    static func trackKey(host: String?, share: String?, path: String) -> String {
        "\(host ?? "")\u{1e}\(share ?? "")\u{1e}\(path)"
    }

    static func displayAlbum(_ track: LibraryTrack) -> String {
        track.album.isEmpty ? "未知专辑" : track.album
    }

    static func parentPath(_ path: String) -> String {
        path.split(separator: "/").dropLast().joined(separator: "/")
    }

    static func sourceCount(_ tracks: [LibraryTrack]) -> Int {
        Set(tracks.map { "\($0.sourceHost)|\($0.sourceShare)" }.filter { $0 != "|" }).count
    }

    static func libraryPath(_ track: LibraryTrack, multiSource: Bool) -> String {
        guard multiSource else { return track.path }
        let prefix = [track.sourceHost, track.sourceShare].filter { !$0.isEmpty }.joined(separator: " · ")
        if prefix.isEmpty { return track.path }
        return track.path.isEmpty ? prefix : prefix + "/" + track.path
    }

    private func applyTracks(_ decoded: [LibraryTrack]) {
        tracks = decoded
        let multiSource = Self.sourceCount(decoded) > 1
        folderTree = Self.buildFolderTree(decoded, multiSource: multiSource)
        rebuildIndexes(decoded, multiSource: multiSource)
    }

    private func rebuildIndexes(_ decoded: [LibraryTrack], multiSource: Bool) {
        var direct: [String: [Int]] = [:]
        var all: [String: [Int]] = [:]
        var artists: [String: [Int]] = [:]
        var albums: [String: [Int]] = [:]
        var counts: [String: Int] = [:]
        for (index, track) in decoded.enumerated() {
            let parent = Self.parentPath(Self.libraryPath(track, multiSource: multiSource))
            direct[parent, default: []].append(index)
            var folder = parent
            while !folder.isEmpty {
                all[folder, default: []].append(index)
                folder = Self.parentPath(folder)
            }
            let artist = Self.displayArtist(track)
            let album = Self.displayAlbum(track)
            artists[artist, default: []].append(index)
            albums[artist + "\u{1e}" + album, default: []].append(index)
            counts[artist, default: 0] += 1
        }
        folderDirect = direct
        folderAll = all
        artistIndexes = artists
        albumIndexes = albums
        artistCounts = counts
        artistNames = artists.keys.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        albumGroups = albums.keys.map { key in
            let parts = key.split(separator: "\u{1e}", maxSplits: 1).map(String.init)
            return AlbumGroup(artist: parts.first ?? "", album: parts.count > 1 ? parts[1] : "")
        }
        .sorted {
            let album = $0.album.localizedStandardCompare($1.album)
            if album != .orderedSame { return album == .orderedAscending }
            return $0.artist.localizedStandardCompare($1.artist) == .orderedAscending
        }
    }

    private static func sortedLyrics(_ lines: [LyricLine]) -> [LyricLine] {
        lines.sorted { $0.time < $1.time }
    }

    private func retryPendingLibraryStart() {
        guard let index = pendingPlay.resolvedIndex(in: tracks) else {
            pendingPlay.clear()
            pendingQueueStart = nil
            errorText = "这首曲目已不在当前曲库"
            return
        }
        if let pending = pendingQueueStart,
           pending.indexes.indices.contains(pending.start),
           pending.indexes[pending.start] == index,
           pending.indexes.allSatisfy({ tracks.indices.contains($0) }) {
            playQueue(pending.indexes, start: pending.start)
        } else {
            // The library changed since this start was queued. Falling back
            // to the verified track is safer than replaying stale indexes.
            playQueue([index], start: 0)
        }
    }

    /// Reopen output if needed, resume the decoder, and only then mark the
    /// gate playing. A failed reopen leaves `.starting` so recovery can finish.
    private func finishPendingPlayback() {
        guard gate.wantsPlayback, !pendingPlay.isPending else { return }
        let opened = audio.isRunning || reopenOutput()
        guard gate.allowsDecoderResume(outputOpened: opened && audio.isRunning) else { return }
        let epoch = commandEpoch.current()
        engineQueue.async {
            if !chifi_is_playing() {
                chifi_resume()
            }
            if self.commandEpoch.current() != epoch {
                chifi_pause()
                return
            }
            let decoderPlaying = chifi_is_playing()
            Task { @MainActor in
                guard self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning else { return }
                self.gate.markPlaying()
                self.playback.status.playing = true
                self.pendingPlay.clear()
                self.pendingQueueStart = nil
            }
        }
    }

    private func enqueuePause() {
        commandEpoch.bump()
        engineQueue.async { chifi_pause() }
    }

    private func beginTrackLoad() -> UInt64 {
        let load = trackLoad.begin()
        trackLoading = true
        return load
    }

    @discardableResult
    private func finishTrackLoad(_ load: UInt64) -> Bool {
        let finished = trackLoad.finish(load)
        if finished {
            trackLoading = false
        }
        return finished
    }

    /// The decoder was stopped for a rate change and the restart failed (for
    /// example a transient SMB error). Rust keeps the saved position; leaving
    /// the gate paused makes the next Play retry the current track instead of
    /// claiming to play silence.
    private func handleRateSwitchFailure() {
        playback.status.playing = false
        gate.userPaused()
        lastAppliedOutputRequest = nil
        lastAppliedOutputRoute = nil
        errorText = "切换采样率失败，请重试"
    }

    private func pausePlayback(userInitiated: Bool) {
        if userInitiated {
            gate.userPaused()
            pendingPlay.clear()
            pendingQueueStart = nil
        }
        if playback.status.playing {
            playback.status.playing = false
        }
        enqueuePause()
    }

    private func resumePlayback() {
        if pendingPlay.isPending {
            retryPendingLibraryStart()
            return
        }
        guard gate.userStartedPlay() else {
            errorText = "通话或系统占用音频时无法开始播放"
            return
        }
        finishPendingPlayback()
        if gate.phase == .starting, errorText.isEmpty, !audio.isRunning {
            errorText = "无法重新打开音频输出"
        }
    }

    private func skipTrack(_ change: @escaping () -> String) {
        guard !busy else {
            errorText = "正在扫描或连接，请稍候"
            return
        }
        let action = gate.userSkippedTrack()
        guard action != .ignore else { return }
        pendingPlay.clear()
        pendingQueueStart = nil
        let load = beginTrackLoad()
        if action == .play {
            _ = reopenOutput(restartCurrent: false)
        }
        let epoch = commandEpoch.current()
        engineQueue.async {
            _ = change()
            if action != .play || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            let statusJSON = Engine.status()
            let queueJSON = Engine.queue()
            let decoderPlaying = chifi_is_playing()
            Task { @MainActor in
                guard self.finishTrackLoad(load) else { return }
                self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? []
                if action == .play, self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning {
                    self.gate.markPlaying()
                    self.playback.status.playing = true
                } else {
                    self.enqueuePause()
                    self.playback.status.playing = false
                }
                self.adoptTrackRate(from: statusJSON)
                self.refresh()
                self.loadLyricsAndCover()
            }
        }
    }

    /// Take the new track's PCM rate before the next recovery or route change.
    private func adoptTrackRate(from statusJSON: String) {
        guard let decoded: PlayerStatus = Engine.decodeList(statusJSON), decoded.pcmRate > 0 else { return }
        guard decoded.pcmRate != intendedPcmRate else { return }
        intendedPcmRate = decoded.pcmRate
        reopenOutput()
    }

    /// Reopen output for `intendedPcmRate` and tell the decoder the rate the
    /// engine actually opened. Every recovery path uses this check.
    @discardableResult
    func reopenOutput(restartCurrent: Bool = true) -> Bool {
        syncRoute()
        guard gate.allowsReopen(engineRunning: audio.isRunning) else { return false }
        guard !applyingRoute else { return audio.isRunning }
        applyingRoute = true
        defer { applyingRoute = false }

        let session = AVAudioSession.sharedInstance()
        let sessionHz = UInt32((session.sampleRate > 0 ? session.sampleRate : 48_000).rounded())
        let requested = chifi_requested_output_rate(
            usbAudioConnected,
            intendedPcmRate,
            sessionHz,
            followRate,
            dacFixedRate,
            dacMaxRate
        )
        if requestedRate != requested {
            requestedRate = requested
        }
        let wasRunning = audio.isRunning
        let oldRate = audio.openedRate
        let routeKey = "\(outputDeviceName)\u{1e}\(outputPortLabel)\u{1e}\(usbAudioConnected)"
        // The session may open a nearby rate instead of the exact request
        // (for example 88.2 kHz requested, 96 kHz opened). Once the current
        // session rate matches the opened engine rate, repeating the same
        // request is a no-op and would otherwise mute/unmute the mixer every
        // refresh tick.
        if wasRunning,
           lastAppliedOutputRequest == requested,
           lastAppliedOutputRoute == routeKey,
           abs(oldRate - Double(sessionHz)) < 1 {
            return true
        }
        rateOpGeneration &+= 1
        let op = rateOpGeneration
        let mutes = wasRunning && (
            abs(Double(requested) - oldRate) >= 1 ||
            abs(Double(sessionHz) - oldRate) >= 1
        )
        var muteToken: UInt64 = 0
        if mutes {
            muteGeneration &+= 1
            muteToken = muteGeneration
            audio.setMuted(true)
        }
        let applied = audio.apply(requestedRate: Double(requested), usbAudio: usbAudioConnected)
        let appliedHz = UInt32(applied.rate.rounded())
        if sessionRate != appliedHz {
            sessionRate = appliedHz
        }
        guard applied.started else {
            if mutes, muteGeneration == muteToken {
                audio.setMuted(false)
            }
            gate.noteReopenFailure()
            if errorText != "无法重新打开音频输出" {
                errorText = "无法重新打开音频输出"
            }
            return false
        }
        gate.noteReopenSuccess()
        lastAppliedOutputRequest = requested
        lastAppliedOutputRoute = routeKey
        if errorText == "无法重新打开音频输出" {
            errorText = ""
        }
        let actualHz = appliedHz
        let epoch = commandEpoch.current()
        let keepPaused = gate.keepsDecoderPaused
        engineQueue.async {
            let changed = restartCurrent
                ? chifi_set_output_rate(actualHz)
                : chifi_set_output_rate_deferred(actualHz)
            if keepPaused || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            let failed = changed == 0
            if mutes || failed {
                DispatchQueue.main.async {
                    if mutes, self.muteGeneration == muteToken {
                        self.audio.setMuted(false)
                    }
                    if failed, self.rateOpGeneration == op {
                        self.handleRateSwitchFailure()
                    }
                }
            }
        }
        return true
    }

    private func refresh() {
        if scanning {
            var folders: UInt32 = 0
            var tracks: UInt32 = 0
            var skipped: UInt32 = 0
            _ = chifi_scan_progress(&folders, &tracks, &skipped)
            let progress = "正在导入… 已看 \(folders) 个文件夹，找到 \(tracks) 首"
            if statusText != progress {
                statusText = progress
            }
            return
        }
        if let deadline = sleepDeadline, Date() >= deadline {
            sleepDeadline = nil
            sleepMinutes = 0
            statusText = "睡眠定时：已暂停"
            pausePlayback(userInitiated: true)
        }
        guard !refreshing else { return }
        refreshing = true
        engineQueue.async {
            let statusJSON = Engine.status()
            Task { @MainActor in
                self.refreshing = false
                if let decoded: PlayerStatus = Engine.decodeList(statusJSON) {
                    // `restoreLibrary` gives the engine a queue without opening
                    // a track, so `status` initially names the first library
                    // entry with no source/output rate. Do not let that phantom
                    // status overwrite the remembered last track/position.
                    let hasLoadedTrack = decoded.sourceRate > 0 || decoded.pcmRate > 0
                    if hasLoadedTrack {
                        let key = Self.trackKey(host: decoded.host, share: decoded.share, path: decoded.path)
                        if self.currentTrack.key != key {
                            self.currentTrack.key = key
                        }
                        let titleChanged = decoded.title != self.playback.status.title || decoded.path != self.playback.status.path
                        let wasPlaying = self.playback.status.playing
                        self.playback.status = decoded
                        if titleChanged {
                            self.rememberRecent(decoded)
                            self.loadLyricsAndCover()
                        }
                        self.saveLastPlayback(decoded)
                        if self.sleepEndOfTrack && wasPlaying && !decoded.playing && !titleChanged {
                            self.sleepEndOfTrack = false
                            self.statusText = "睡眠定时：已暂停"
                            self.gate.userPaused()
                        }
                    }
                    self.syncRoute()
                    var rateChanged = false
                    if !self.trackLoad.inFlight, decoded.pcmRate > 0,
                       decoded.pcmRate != self.intendedPcmRate {
                        self.intendedPcmRate = decoded.pcmRate
                        rateChanged = true
                    }
                    if rateChanged {
                        self.reopenOutput()
                    }
                    // A load or skip owns the decoder until the new track is
                    // open. Recovery must not resume the track that is still loaded.
                    if self.gate.wantsPlayback, !self.trackLoad.inFlight, !self.pendingPlay.isPending {
                        if rateChanged || self.gate.phase != .playing || !self.audio.isRunning {
                            self.finishPendingPlayback()
                        }
                    } else if !self.gate.wantsPlayback {
                        self.reopenOutput()
                    }
                    if hasLoadedTrack {
                        self.updateNowPlaying()
                    }
                }
            }
        }
    }

    private func loadLyricsAndCover() {
        engineQueue.async {
            let json = Engine.lyrics()
            let queueJSON = Engine.queue()
            let cover = Engine.cover()
            Engine.refreshTags()
            Task { @MainActor in
                let local = Self.sortedLyrics(Engine.decodeList(json) ?? [])
                self.playback.lyrics = local
                self.playback.queueIndexes = Engine.decodeList(queueJSON) ?? []
                self.applyCover(cover, path: self.playback.status.path)
                if local.isEmpty {
                    self.fetchOnlineLyrics()
                }
            }
        }
    }

    private func applyCover(_ base64: String, path: String) {
        lastCoverPath = path
        guard let data = Data(base64Encoded: base64), let image = UIImage(data: data) else {
            playback.coverImage = nil
            return
        }
        playback.coverImage = image
    }

    private func configureSession() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setActive(true)
        } catch {
            errorText = error.localizedDescription
        }
    }

    private func observeRouteChanges() {
        routeObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.routeChangeNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] notification in
            Task { @MainActor in
                guard let self else { return }
                let reasonValue = notification.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt
                let reason = reasonValue.flatMap(AVAudioSession.RouteChangeReason.init(rawValue:))
                if reason == .oldDeviceUnavailable {
                    // Headphones or a USB DAC unplugged. Pause so playback
                    // does not jump to the speaker.
                    self.gate.enterRoutePause()
                    self.pausePlayback(userInitiated: false)
                    self.audio.stop()
                    self.syncRoute()
                    return
                }
                self.syncRoute()
                if self.gate.phase == .playing || self.gate.phase == .starting || self.gate.phase == .idle {
                    self.gate.resetRetries()
                }
                self.reopenOutput()
            }
        }
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.syncRoute()
                self.reopenOutput()
            }
        }
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] notification in
            Task { @MainActor in
                self?.handleInterruption(notification)
            }
        }
    }

    private func handleInterruption(_ notification: Notification) {
        let typeValue = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
        guard let typeValue, let type = AVAudioSession.InterruptionType(rawValue: typeValue) else { return }
        switch type {
        case .began:
            gate.interruptionBegan()
            pausePlayback(userInitiated: false)
            audio.stop()
        case .ended:
            let optionsValue = notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt
            let shouldResume = optionsValue.map {
                AVAudioSession.InterruptionOptions(rawValue: $0).contains(.shouldResume)
            } ?? false
            if gate.interruptionEnded(shouldResume: shouldResume) {
                if pendingPlay.isPending {
                    retryPendingLibraryStart()
                } else {
                    finishPendingPlayback()
                }
            } else {
                playback.status.playing = false
                enqueuePause()
            }
        @unknown default:
            break
        }
    }

    /// Update route labels and, if an external output just disappeared,
    /// pause before any reopen can start playback on the speaker.
    private func syncRoute() {
        let route = audio.currentRoute()
        if outputDeviceName != route.deviceName {
            outputDeviceName = route.deviceName
        }
        if outputPortLabel != route.portLabel {
            outputPortLabel = route.portLabel
        }
        if usbAudioConnected != route.usbAudio {
            usbAudioConnected = route.usbAudio
        }
        if route.sessionRate > 0 {
            let current = UInt32(route.sessionRate.rounded())
            if sessionRate != current {
                sessionRate = current
            }
        }
        if gate.noteRoute(routeKind(route)) {
            pausePlayback(userInitiated: false)
            audio.stop()
        }
    }

    private func routeKind(_ route: OutputRoute) -> OutputRouteKind {
        switch route.portLabel {
        case "手机喇叭", "听筒", "未连接":
            return .builtIn
        default:
            return .external
        }
    }

    private func configureRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.togglePlay() }
            return .success
        }
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in
                self?.pausePlayback(userInitiated: true)
            }
            return .success
        }
        center.nextTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.next() }
            return .success
        }
        center.previousTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.previous() }
            return .success
        }
        center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let event = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            Task { @MainActor in self?.seek(event.positionTime) }
            return .success
        }
    }

    private func updateNowPlaying() {
        let key = [
            playback.status.path, playback.status.title, playback.status.artist,
            playback.status.album, "\(playback.status.durationSecs)",
            "\(playback.status.playing)", "\(playback.coverImage != nil)",
        ].joined(separator: "\u{1e}")
        let now = Date()
        guard key != lastNowPlayingKey || now.timeIntervalSince(lastNowPlayingAt) >= 1 else { return }
        lastNowPlayingKey = key
        lastNowPlayingAt = now
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: playback.status.title,
            MPMediaItemPropertyArtist: playback.status.artist,
            MPMediaItemPropertyAlbumTitle: playback.status.album,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: playback.status.positionSecs,
            MPMediaItemPropertyPlaybackDuration: playback.status.durationSecs,
            MPNowPlayingInfoPropertyPlaybackRate: playback.status.playing ? 1.0 : 0.0,
        ]
        if let coverImage = playback.coverImage {
            info[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: coverImage.size) { _ in coverImage }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    func connect(_ source: NasSource) {
        host = source.host
        share = source.share
        user = source.user
        root = source.root
        password = NasKeychain.load(source)
        connect()
    }

    private func rememberCurrentSource() {
        let source = NasSource(host: host, share: share, user: user, root: root)
        if !sources.contains(where: { $0.id == source.id }) {
            sources.append(source)
        }
        Self.saveSources(sources)
        if !password.isEmpty {
            NasKeychain.save(password, source: source)
        }
        Engine.rememberSource(host: host, share: share, user: user, password: password, root: root)
    }

    private func reconnectSavedSources() {
        PlayerModel.rememberSavedSources()
        guard !connected, !host.isEmpty, !share.isEmpty else { return }
        let source = NasSource(host: host, share: share, user: user, root: root)
        let saved = NasKeychain.load(source)
        guard !saved.isEmpty else { return }
        password = saved
        connect()
    }

    private func saveSettings() {
        UserDefaults.standard.set(host, forKey: "nas.host")
        UserDefaults.standard.set(share, forKey: "nas.share")
        UserDefaults.standard.set(user, forKey: "nas.user")
        UserDefaults.standard.set(root, forKey: "nas.root")
        saveDacSettings()
    }

    private func saveDacSettings() {
        UserDefaults.standard.set(followRate, forKey: "dac.followSource")
        UserDefaults.standard.set(followRate, forKey: "player.followRate")
        UserDefaults.standard.set(Int(dacFixedRate), forKey: "dac.fixedRate")
        UserDefaults.standard.set(Int(dacMaxRate), forKey: "dac.maxRate")
    }

    nonisolated private static func rememberSavedSources() {
        for source in loadSources() {
            let password = NasKeychain.load(source)
            Engine.rememberSource(
                host: source.host,
                share: source.share,
                user: source.user,
                password: password,
                root: source.root
            )
        }
    }

    nonisolated private static func loadSources() -> [NasSource] {
        guard let data = UserDefaults.standard.data(forKey: "nas.sources") else { return [] }
        return (try? JSONDecoder().decode([NasSource].self, from: data)) ?? []
    }

    private static func saveSources(_ sources: [NasSource]) {
        if let data = try? JSONEncoder().encode(sources) {
            UserDefaults.standard.set(data, forKey: "nas.sources")
        }
    }

    private func rememberRecent(_ status: PlayerStatus) {
        guard let track = tracks.first(where: {
            $0.path == status.path
                && $0.sourceHost == (status.host ?? "")
                && $0.sourceShare == (status.share ?? "")
        }) ?? tracks.first(where: { $0.path == status.path }) else { return }
        recentIds.removeAll { $0 == track.id || $0 == track.legacyId }
        recentIds.insert(track.id, at: 0)
        if recentIds.count > 80 {
            recentIds = Array(recentIds.prefix(80))
        }
        UserDefaults.standard.set(recentIds, forKey: "player.recent")
    }

    private func saveLastPlayback(_ status: PlayerStatus) {
        guard !status.path.isEmpty, status.sourceRate > 0 else { return }
        let now = Date()
        guard status.path != lastSavedPlaybackPath
            || now.timeIntervalSince(lastSavedPlaybackAt) >= 1 else { return }
        lastSavedPlaybackPath = status.path
        lastSavedPlaybackAt = now
        UserDefaults.standard.set(status.path, forKey: "player.lastPath")
        UserDefaults.standard.set(status.host ?? "", forKey: "player.lastHost")
        UserDefaults.standard.set(status.share ?? "", forKey: "player.lastShare")
        UserDefaults.standard.set(status.positionSecs, forKey: "player.lastPosition")
    }

    private func restoreLastPlayback() {
        guard !didRestoreLastPlayback, gate.phase == .idle else { return }
        didRestoreLastPlayback = true
        let path = UserDefaults.standard.string(forKey: "player.lastPath") ?? ""
        guard !path.isEmpty else { return }
        let host = UserDefaults.standard.string(forKey: "player.lastHost") ?? ""
        let share = UserDefaults.standard.string(forKey: "player.lastShare") ?? ""
        guard let index = tracks.firstIndex(where: {
            $0.path == path && (host.isEmpty || $0.sourceHost == host) && (share.isEmpty || $0.sourceShare == share)
        }) ?? tracks.firstIndex(where: { $0.path == path }) else { return }
        let position = UserDefaults.standard.double(forKey: "player.lastPosition")
        playQueue([index], start: 0, resumeAt: position)
    }

    private func fetchOnlineLyrics() {
        let title = playback.status.title
        let artist = playback.status.artist
        let album = playback.status.album
        let duration = playback.status.durationSecs
        let path = playback.status.path
        guard !title.isEmpty else { return }
        Task {
            let lines = await LyricsLookup.fetch(title: title, artist: artist, album: album, duration: duration, source: self.lyricsSource)
            await MainActor.run {
                guard self.playback.status.path == path, self.playback.lyrics.isEmpty, !lines.isEmpty else { return }
                self.playback.lyrics = lines
            }
        }
    }

    nonisolated private static func lrclibLyrics(title: String, artist: String, album: String, duration: Double) async -> [LyricLine] {
        var components = URLComponents(string: "https://lrclib.net/api/get")
        components?.queryItems = [
            URLQueryItem(name: "track_name", value: title),
            URLQueryItem(name: "artist_name", value: artist),
            URLQueryItem(name: "album_name", value: album),
            URLQueryItem(name: "duration", value: duration > 0 ? String(Int(duration.rounded())) : nil),
        ]
        guard let url = components?.url else { return [] }
        var request = URLRequest(url: url)
        request.setValue("CHIFI-Studio iPhone", forHTTPHeaderField: "User-Agent")
        if let (data, response) = try? await URLSession.shared.data(for: request),
           let http = response as? HTTPURLResponse, http.statusCode == 200,
           let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            let lines = lyricsFromLrclibObject(object)
            if !lines.isEmpty { return lines }
        }
        var search = URLComponents(string: "https://lrclib.net/api/search")
        search?.queryItems = [URLQueryItem(name: "q", value: [artist, title].filter { !$0.isEmpty }.joined(separator: " "))]
        guard let searchURL = search?.url else { return [] }
        var searchRequest = URLRequest(url: searchURL)
        searchRequest.setValue("CHIFI-Studio iPhone", forHTTPHeaderField: "User-Agent")
        guard let (data, response) = try? await URLSession.shared.data(for: searchRequest),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let hits = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            return []
        }
        for hit in hits {
            let lines = lyricsFromLrclibObject(hit)
            if !lines.isEmpty { return lines }
        }
        return []
    }

    nonisolated private static func lyricsFromLrclibObject(_ object: [String: Any]) -> [LyricLine] {
        let synced = (object["syncedLyrics"] as? String) ?? ""
        let plain = (object["plainLyrics"] as? String) ?? ""
        let text = synced.isEmpty ? plain : synced
        return parseLooseLyrics(text)
    }

    nonisolated private static func parseLooseLyrics(_ text: String) -> [LyricLine] {
        var lines: [LyricLine] = []
        for raw in text.split(whereSeparator: \.isNewline) {
            let line = String(raw)
            if let match = line.range(of: #"\[(\d+):(\d+(?:\.\d+)?)\]"#, options: .regularExpression) {
                let stamp = String(line[match]).dropFirst().dropLast()
                let parts = stamp.split(separator: ":")
                let time = (Double(parts.first ?? "0") ?? 0) * 60 + (Double(parts.last ?? "0") ?? 0)
                let lyric = line[match.upperBound...].trimmingCharacters(in: .whitespaces)
                if !lyric.isEmpty {
                    lines.append(LyricLine(time: time, text: lyric))
                }
            } else if !line.trimmingCharacters(in: .whitespaces).isEmpty && !line.hasPrefix("[") {
                lines.append(LyricLine(time: Double(lines.count), text: line))
            }
        }
        return lines.sorted { $0.time < $1.time }
    }

    static func eqPreset(_ name: String) -> [Float] {
        switch name {
        case "bass": return [6, 5, 3, 1, 0, 0, 0, 0, 0, 0]
        case "rock": return [4, 3, 1, 0, -1, 1, 2, 3, 3, 2]
        case "vocal": return [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1]
        case "classical": return [0, 0, 0, 0, 0, 0, -1.5, -2, -2.5, -3]
        case "jazz": return [2, 1.5, 0.5, 1, 2, 2.5, 1.5, 0.5, 1.5, 2]
        case "pop": return [3.5, 2.5, 0.5, -1, -1.5, -1, 0.5, 2, 3, 3.5]
        default: return Array(repeating: 0, count: 10)
        }
    }

    nonisolated private static func loadLyricsFontSize() -> Double {
        let stored = UserDefaults.standard.object(forKey: "player.lyricsFontSize") as? Double ?? 15
        return min(36, max(12, stored))
    }

    nonisolated private static func loadLyricsOffsets() -> [String: Double] {
        guard let stored = UserDefaults.standard.dictionary(forKey: "player.lyricsOffsets") else { return [:] }
        var offsets: [String: Double] = [:]
        for (key, value) in stored {
            if let number = value as? Double {
                offsets[key] = number
            } else if let number = value as? NSNumber {
                offsets[key] = number.doubleValue
            }
        }
        return offsets
    }

    private static func saveLyricsOffsets(_ offsets: [String: Double]) {
        UserDefaults.standard.set(offsets, forKey: "player.lyricsOffsets")
    }

    nonisolated private static func loadRatings() -> [String: Int] {
        (UserDefaults.standard.dictionary(forKey: "player.ratings") as? [String: Int]) ?? [:]
    }

    private static func saveRatings(_ ratings: [String: Int]) {
        UserDefaults.standard.set(ratings, forKey: "player.ratings")
    }

    nonisolated private static func loadPlaylists() -> [SavedPlaylist] {
        guard let data = UserDefaults.standard.data(forKey: "player.playlists") else { return [] }
        return (try? JSONDecoder().decode([SavedPlaylist].self, from: data)) ?? []
    }

    private static func savePlaylists(_ playlists: [SavedPlaylist]) {
        if let data = try? JSONEncoder().encode(playlists) {
            UserDefaults.standard.set(data, forKey: "player.playlists")
        }
    }

    nonisolated private static func loadProfiles() -> [ListenProfile] {
        guard let data = UserDefaults.standard.data(forKey: "player.profiles") else { return [] }
        return (try? JSONDecoder().decode([ListenProfile].self, from: data)) ?? []
    }

    private static func saveProfiles(_ profiles: [ListenProfile]) {
        if let data = try? JSONEncoder().encode(profiles) {
            UserDefaults.standard.set(data, forKey: "player.profiles")
        }
    }

    private static func loadEqGains() -> [Float] {
        let stored = UserDefaults.standard.array(forKey: "player.eqGains") as? [Double]
        guard let stored, stored.count == 10 else { return Array(repeating: 0, count: 10) }
        return stored.map { Float($0) }
    }

    nonisolated private static func libraryURL() -> URL {
        let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder.appendingPathComponent("chifi-library.json")
    }

    nonisolated private static func loadLibraryJSON() -> String? {
        try? String(contentsOf: libraryURL(), encoding: .utf8)
    }

    private static func saveLibraryJSON(_ json: String) {
        try? json.write(to: libraryURL(), atomically: true, encoding: .utf8)
    }

    private static func buildFolderTree(_ tracks: [LibraryTrack], multiSource: Bool) -> [FolderNode] {
        final class Builder {
            var name: String
            var path: String
            var children: [String: Builder] = [:]
            var trackCount = 0
            init(name: String, path: String) {
                self.name = name
                self.path = path
            }
        }
        let root = Builder(name: "", path: "")
        for track in tracks {
            let parent = parentPath(libraryPath(track, multiSource: multiSource))
            let parts = parent.split(separator: "/").map(String.init)
            var node = root
            var built = ""
            for part in parts {
                built = built.isEmpty ? part : built + "/" + part
                if node.children[part] == nil {
                    node.children[part] = Builder(name: part, path: built)
                }
                node = node.children[part]!
                node.trackCount += 1
            }
        }
        func freeze(_ builder: Builder) -> [FolderNode] {
            builder.children.values
                .map { child in
                    FolderNode(
                        name: child.name,
                        path: child.path,
                        children: freeze(child),
                        trackCount: child.trackCount
                    )
                }
                .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }
        return freeze(root)
    }
}

enum NasKeychain {
    static func save(_ password: String, source: NasSource) {
        let account = account(source)
        let data = Data(password.utf8)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "studio.chifi.player.nas",
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
        var add = query
        add[kSecValueData as String] = data
        SecItemAdd(add as CFDictionary, nil)
    }

    static func load(_ source: NasSource) -> String {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "studio.chifi.player.nas",
            kSecAttrAccount as String: account(source),
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data,
              let password = String(data: data, encoding: .utf8) else {
            return ""
        }
        return password
    }

    private static func account(_ source: NasSource) -> String {
        "\(source.host)|\(source.share)|\(source.user)"
    }
}

/// Serial token for engine commands. Pause, interruption, and unplug bump it
/// so a start that was already queued cannot keep the decoder running.
private final class CommandEpoch: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0

    func current() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func bump() {
        lock.lock()
        value += 1
        lock.unlock()
    }
}
