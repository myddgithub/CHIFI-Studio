import AVFoundation
import Combine
import Foundation
import MediaPlayer

@MainActor
final class PlayerModel: ObservableObject {
    static let standardRates: [UInt32] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000]

    @Published var host = UserDefaults.standard.string(forKey: "nas.host") ?? ""
    @Published var share = UserDefaults.standard.string(forKey: "nas.share") ?? "Music"
    @Published var user = UserDefaults.standard.string(forKey: "nas.user") ?? ""
    @Published var password = ""
    @Published var root = UserDefaults.standard.string(forKey: "nas.root") ?? ""
    @Published var connected = false
    @Published var folder = ""
    @Published var items: [DirItem] = []
    @Published var tracks: [LibraryTrack] = []
    @Published var status = PlayerStatus.empty
    @Published var lyrics: [LyricLine] = []
    @Published var volume: Float = 0.85
    @Published var eqOn = false
    @Published var eqGains: [Float] = Array(repeating: 0, count: 10)
    @Published var replayGain = false
    @Published var followRate = UserDefaults.standard.object(forKey: "dac.followSource") as? Bool
        ?? UserDefaults.standard.object(forKey: "output.followRate") as? Bool
        ?? true
    @Published var dacFixedRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.fixedRate")
        return stored > 0 ? UInt32(stored) : 48_000
    }()
    @Published var dacMaxRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.maxRate")
        return stored > 0 ? min(UInt32(stored), 192_000) : 192_000
    }()
    @Published var outputDeviceName = "系统输出"
    @Published var outputPortLabel = "未连接"
    @Published var usbAudioConnected = false
    @Published var sessionRate: UInt32 = 48_000
    @Published var requestedRate: UInt32 = 48_000
    @Published var errorText = ""
    @Published var busy = false

    private let engineQueue = DispatchQueue(label: "studio.chifi.engine")
    private let audio = AudioOutput()
    private var timer: Timer?
    private var refreshing = false
    private var applyingRoute = false
    private var lastAppliedPcmRate: UInt32 = 0
    private var routeObserver: NSObjectProtocol?
    private var configObserver: NSObjectProtocol?

    init() {
        configureSession()
        configureRemoteCommands()
        observeRouteChanges()
        refreshRouteLabels()
        DispatchQueue.main.async { [weak self] in
            self?.applyOutputRoute(sourcePcm: 0)
        }
        engineQueue.async {
            chifi_set_volume(0.85)
            chifi_set_follow_source_rate(true)
        }
        timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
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
    }

    func connect() {
        busy = true
        errorText = ""
        let host = host, share = share, user = user, password = password, root = root
        engineQueue.async {
            let result = Engine.connect(host: host, share: share, user: user, password: password, root: root)
            let listed = result == "ok" ? Engine.list("") : ""
            Task { @MainActor in
                self.busy = false
                if result == "ok" {
                    self.connected = true
                    self.saveSettings()
                    self.folder = ""
                    if let decoded: [DirItem] = Engine.decodeList(listed) {
                        self.items = decoded
                    } else {
                        self.errorText = listed
                    }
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
        busy = true
        let folder = folder
        engineQueue.async {
            let json = Engine.scan(folder)
            Task { @MainActor in
                self.busy = false
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.tracks = decoded
                    self.errorText = decoded.isEmpty ? "这个文件夹里没有可播放的曲目" : "已扫描 \(decoded.count) 首"
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func play(_ index: Int) {
        busy = true
        errorText = ""
        try? AVAudioSession.sharedInstance().setActive(true)
        engineQueue.async {
            let prepared = Engine.prepare(index)
            Task { @MainActor in
                let pcm = (Engine.decodeList(prepared) as PrepareInfo?)?.pcmRate ?? 0
                self.applyOutputRoute(sourcePcm: pcm)
                guard self.audio.isRunning else {
                    self.busy = false
                    return
                }
                self.engineQueue.async {
                    let result = Engine.play(index)
                    let lyricJSON = Engine.lyrics()
                    Task { @MainActor in
                        self.busy = false
                        if result != "ok" {
                            self.errorText = result
                        }
                        self.lyrics = Engine.decodeList(lyricJSON) ?? []
                        self.refresh()
                    }
                }
            }
        }
    }

    func togglePlay() {
        if status.playing {
            engineQueue.async { chifi_pause() }
        } else if status.title.isEmpty {
            if !tracks.isEmpty { play(0) }
        } else {
            engineQueue.async { chifi_resume() }
        }
    }

    func next() {
        engineQueue.async {
            _ = Engine.next()
            let lyricJSON = Engine.lyrics()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(lyricJSON) ?? []
                self.refresh()
            }
        }
    }

    func previous() {
        engineQueue.async {
            _ = Engine.previous()
            let lyricJSON = Engine.lyrics()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(lyricJSON) ?? []
                self.refresh()
            }
        }
    }

    func seek(_ secs: Double) {
        engineQueue.async { _ = Engine.seek(secs) }
    }

    func applyVolume() {
        let volume = volume
        engineQueue.async { chifi_set_volume(volume) }
    }

    func applyEq() {
        let enabled = eqOn
        let gains = eqGains
        engineQueue.async {
            gains.withUnsafeBufferPointer { buffer in
                chifi_set_eq(enabled, buffer.baseAddress)
            }
        }
    }

    func applyReplayGain() {
        let enabled = replayGain
        engineQueue.async { chifi_set_replaygain(enabled) }
    }

    func applyFollowRate() {
        applyDacSettings()
    }

    func applyDacSettings() {
        if dacFixedRate > dacMaxRate {
            dacFixedRate = dacMaxRate
        }
        saveDacSettings()
        applyOutputRoute(sourcePcm: currentPcmRate)
        let follow = followRate
        engineQueue.async { chifi_set_follow_source_rate(follow) }
    }

    func applyOutputRoute(sourcePcm: UInt32) {
        guard !applyingRoute else { return }
        applyingRoute = true
        defer { applyingRoute = false }

        refreshRouteLabels()
        let session = AVAudioSession.sharedInstance()
        let sessionHz = UInt32((session.sampleRate > 0 ? session.sampleRate : 48_000).rounded())
        let requested = chifi_requested_output_rate(
            usbAudioConnected,
            sourcePcm,
            sessionHz,
            followRate,
            dacFixedRate,
            dacMaxRate
        )
        requestedRate = requested
        let applied = audio.apply(requestedRate: Double(requested), usbAudio: usbAudioConnected)
        sessionRate = UInt32(applied.rate.rounded())
        guard applied.started else {
            errorText = "无法重新打开音频输出"
            lastAppliedPcmRate = 0
            return
        }
        if errorText == "无法重新打开音频输出" {
            errorText = ""
        }
        lastAppliedPcmRate = sourcePcm
        let actualHz = sessionRate
        engineQueue.async {
            _ = chifi_set_output_rate(actualHz)
        }
    }

    private var currentPcmRate: UInt32 {
        if status.pcmRate > 0 {
            return status.pcmRate
        }
        return 0
    }

    private func refresh() {
        guard !refreshing else { return }
        refreshing = true
        engineQueue.async {
            let statusJSON = Engine.status()
            let libraryJSON = Engine.library()
            Task { @MainActor in
                self.refreshing = false
                if let decoded: PlayerStatus = Engine.decodeList(statusJSON) {
                    let titleChanged = decoded.title != self.status.title || decoded.path != self.status.path
                    let pcmChanged = decoded.pcmRate != self.lastAppliedPcmRate && decoded.pcmRate > 0
                    self.status = decoded
                    if titleChanged {
                        self.reloadLyrics()
                    }
                    if pcmChanged || !self.audio.isRunning {
                        self.applyOutputRoute(sourcePcm: decoded.pcmRate)
                    }
                    self.updateNowPlaying()
                }
                if let decoded: [LibraryTrack] = Engine.decodeList(libraryJSON), !decoded.isEmpty {
                    self.tracks = decoded
                }
            }
        }
    }

    private func reloadLyrics() {
        engineQueue.async {
            let json = Engine.lyrics()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(json) ?? []
            }
        }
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
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.applyOutputRoute(sourcePcm: self.currentPcmRate)
            }
        }
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.applyOutputRoute(sourcePcm: self.currentPcmRate)
            }
        }
    }

    private func refreshRouteLabels() {
        let route = audio.currentRoute()
        outputDeviceName = route.deviceName
        outputPortLabel = route.portLabel
        usbAudioConnected = route.usbAudio
        if route.sessionRate > 0 {
            sessionRate = UInt32(route.sessionRate.rounded())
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
                self?.engineQueue.async { chifi_pause() }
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
        let info: [String: Any] = [
            MPMediaItemPropertyTitle: status.title,
            MPMediaItemPropertyArtist: status.artist,
            MPMediaItemPropertyAlbumTitle: status.album,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: status.positionSecs,
            MPMediaItemPropertyPlaybackDuration: status.durationSecs,
            MPNowPlayingInfoPropertyPlaybackRate: status.playing ? 1.0 : 0.0,
        ]
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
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
        UserDefaults.standard.set(Int(dacFixedRate), forKey: "dac.fixedRate")
        UserDefaults.standard.set(Int(dacMaxRate), forKey: "dac.maxRate")
    }
}
