import Foundation

struct DirItem: Codable, Identifiable {
    var name: String
    var path: String
    var isDir: Bool
    var size: UInt64
    var id: String { path }

    enum CodingKeys: String, CodingKey {
        case name, path, size
        case isDir = "is_dir"
    }
}

struct LibraryTrack: Codable, Identifiable {
    var host: String?
    var share: String?
    var path: String
    var trackId: String
    var title: String
    var artist: String
    var album: String
    var durationSecs: Double
    var cueStart: Double?
    var cueEnd: Double?
    var edited: Bool?
    var sourceHost: String { host ?? "" }
    var sourceShare: String { share ?? "" }
    var id: String { "\(sourceHost)#\(sourceShare)#\(path)#\(trackId)#\(cueStart ?? -1)" }
    var legacyId: String { "\(path)#\(trackId)#\(cueStart ?? -1)" }

    enum CodingKeys: String, CodingKey {
        case host, share, path, title, artist, album
        case trackId = "track_id"
        case durationSecs = "duration_secs"
        case cueStart = "cue_start"
        case cueEnd = "cue_end"
        case edited
    }
}

struct ListenProfile: Codable, Identifiable, Hashable {
    var name: String
    var volume: Float
    var eqOn: Bool
    var eqGains: [Float]
    var replayGain: Bool
    var id: String { name }
}

struct NasSource: Codable, Identifiable, Hashable {
    var host: String
    var share: String
    var user: String
    var root: String
    var id: String { "\(host)|\(share)|\(user)|\(root)" }
    var title: String {
        root.isEmpty ? "\(host) / \(share)" : "\(host) / \(share) / \(root)"
    }
}

struct PlayerStatus: Codable {
    var playing: Bool
    var title: String
    var artist: String
    var album: String
    var path: String
    var host: String?
    var share: String?
    var positionSecs: Double
    var durationSecs: Double
    var outputRate: UInt32
    var sourceRate: UInt32
    var pcmRate: UInt32
    var message: String
    var lyric: String

    enum CodingKeys: String, CodingKey {
        case playing, title, artist, album, path, host, share, message, lyric
        case positionSecs = "position_secs"
        case durationSecs = "duration_secs"
        case outputRate = "output_rate"
        case sourceRate = "source_rate"
        case pcmRate = "pcm_rate"
    }

    init(
        playing: Bool, title: String, artist: String, album: String, path: String,
        host: String? = nil, share: String? = nil,
        positionSecs: Double, durationSecs: Double, outputRate: UInt32, sourceRate: UInt32,
        pcmRate: UInt32 = 0, message: String, lyric: String
    ) {
        self.playing = playing
        self.title = title
        self.artist = artist
        self.album = album
        self.path = path
        self.host = host
        self.share = share
        self.positionSecs = positionSecs
        self.durationSecs = durationSecs
        self.outputRate = outputRate
        self.sourceRate = sourceRate
        self.pcmRate = pcmRate
        self.message = message
        self.lyric = lyric
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        playing = try container.decode(Bool.self, forKey: .playing)
        title = try container.decode(String.self, forKey: .title)
        artist = try container.decode(String.self, forKey: .artist)
        album = try container.decode(String.self, forKey: .album)
        path = try container.decode(String.self, forKey: .path)
        host = try container.decodeIfPresent(String.self, forKey: .host)
        share = try container.decodeIfPresent(String.self, forKey: .share)
        positionSecs = try container.decode(Double.self, forKey: .positionSecs)
        durationSecs = try container.decode(Double.self, forKey: .durationSecs)
        outputRate = try container.decode(UInt32.self, forKey: .outputRate)
        sourceRate = try container.decode(UInt32.self, forKey: .sourceRate)
        pcmRate = try container.decodeIfPresent(UInt32.self, forKey: .pcmRate) ?? 0
        message = try container.decode(String.self, forKey: .message)
        lyric = try container.decode(String.self, forKey: .lyric)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(playing, forKey: .playing)
        try container.encode(title, forKey: .title)
        try container.encode(artist, forKey: .artist)
        try container.encode(album, forKey: .album)
        try container.encode(path, forKey: .path)
        try container.encodeIfPresent(host, forKey: .host)
        try container.encodeIfPresent(share, forKey: .share)
        try container.encode(positionSecs, forKey: .positionSecs)
        try container.encode(durationSecs, forKey: .durationSecs)
        try container.encode(outputRate, forKey: .outputRate)
        try container.encode(sourceRate, forKey: .sourceRate)
        try container.encode(pcmRate, forKey: .pcmRate)
        try container.encode(message, forKey: .message)
        try container.encode(lyric, forKey: .lyric)
    }

    static let empty = PlayerStatus(
        playing: false, title: "", artist: "", album: "", path: "",
        host: "", share: "",
        positionSecs: 0, durationSecs: 0, outputRate: 0, sourceRate: 0, pcmRate: 0,
        message: "", lyric: ""
    )
}

struct LyricWord: Codable, Hashable {
    var time: Double
    var text: String
}

struct LyricLine: Codable, Identifiable {
    var time: Double
    var text: String
    var words: [LyricWord]
    var id: String { "\(time)-\(text)" }

    enum CodingKeys: String, CodingKey {
        case time, text, words
    }

    init(time: Double, text: String, words: [LyricWord] = []) {
        self.time = time
        self.text = text
        self.words = words
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        time = try container.decode(Double.self, forKey: .time)
        text = try container.decode(String.self, forKey: .text)
        words = try container.decodeIfPresent([LyricWord].self, forKey: .words) ?? []
    }
}

struct PrepareInfo: Codable {
    var sourceRate: UInt32
    var pcmRate: UInt32
    var durationSecs: Double

    enum CodingKeys: String, CodingKey {
        case sourceRate = "source_rate"
        case pcmRate = "pcm_rate"
        case durationSecs = "duration_secs"
    }
}

enum Engine {
    static func take(_ pointer: UnsafeMutablePointer<CChar>?) -> String {
        guard let pointer else { return "" }
        let text = String(cString: pointer)
        chifi_string_free(pointer)
        return text
    }

    static func connect(host: String, share: String, user: String, password: String, root: String) -> String {
        host.withCString { hostPtr in
            share.withCString { sharePtr in
                user.withCString { userPtr in
                    password.withCString { passwordPtr in
                        root.withCString { rootPtr in
                            take(chifi_connect(hostPtr, sharePtr, userPtr, passwordPtr, rootPtr))
                        }
                    }
                }
            }
        }
    }

    static func rememberSource(host: String, share: String, user: String, password: String, root: String) {
        host.withCString { hostPtr in
            share.withCString { sharePtr in
                user.withCString { userPtr in
                    password.withCString { passwordPtr in
                        root.withCString { rootPtr in
                            chifi_remember_source(hostPtr, sharePtr, userPtr, passwordPtr, rootPtr)
                        }
                    }
                }
            }
        }
    }

    static func list(_ path: String) -> String {
        path.withCString { take(chifi_list($0)) }
    }

    static func scan(_ folder: String) -> String {
        folder.withCString { take(chifi_scan($0)) }
    }
    static func refreshFolder(_ folder: String, host: String, share: String) -> String {
        folder.withCString { folderPtr in
            host.withCString { hostPtr in
                share.withCString { sharePtr in
                    take(chifi_refresh_folder(folderPtr, hostPtr, sharePtr))
                }
            }
        }
    }

    static func library() -> String { take(chifi_library()) }
    static func restoreLibrary(_ json: String) -> String {
        json.withCString { take(chifi_restore_library($0)) }
    }
    static func prepare(_ index: Int) -> String { take(chifi_prepare(UInt32(index))) }
    static func play(_ index: Int) -> String { take(chifi_play(UInt32(index))) }
    static func playQueue(_ indexes: [Int], start: Int) -> String {
        let values = indexes.map { UInt32($0) }
        return values.withUnsafeBufferPointer { buffer in
            take(chifi_play_queue(buffer.baseAddress, UInt32(values.count), UInt32(start)))
        }
    }
    static func cover() -> String { take(chifi_cover()) }
    static func queue() -> String { take(chifi_queue()) }
    static func queuePlayNext(_ index: Int) -> String { take(chifi_queue_play_next(UInt32(index))) }
    static func queueAppend(_ index: Int) -> String { take(chifi_queue_append(UInt32(index))) }
    static func queueRemove(_ pos: Int) -> String { take(chifi_queue_remove(UInt32(pos))) }
    static func queueClear() { chifi_queue_clear() }
    static func removeTracks(_ indexes: [Int]) -> String {
        let values = indexes.map { UInt32($0) }
        return values.withUnsafeBufferPointer { buffer in
            take(chifi_remove_tracks(buffer.baseAddress, UInt32(values.count)))
        }
    }
    static func updateTracksMeta(_ indexes: [Int], title: String, artist: String, album: String) -> String {
        let values = indexes.map { UInt32($0) }
        return values.withUnsafeBufferPointer { buffer in
            title.withCString { titlePtr in
                artist.withCString { artistPtr in
                    album.withCString { albumPtr in
                        take(chifi_update_tracks_meta(buffer.baseAddress, UInt32(values.count), titlePtr, artistPtr, albumPtr))
                    }
                }
            }
        }
    }
    static func readText(_ path: String) -> String {
        path.withCString { take(chifi_read_text($0)) }
    }
    static func next() -> String { take(chifi_next()) }
    static func previous() -> String { take(chifi_previous()) }
    static func seek(_ secs: Double) -> String { take(chifi_seek(secs)) }
    static func status() -> String { take(chifi_status()) }
    static func lyrics() -> String { take(chifi_lyrics()) }
    static func refreshTags() { chifi_refresh_tags() }

    static func parseLrc(_ text: String) -> String {
        text.withCString { take(chifi_parse_lrc($0)) }
    }

    static func decodeList<T: Decodable>(_ json: String) -> T? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }
}
