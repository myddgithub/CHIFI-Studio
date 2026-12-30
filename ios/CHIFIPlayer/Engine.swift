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
    var path: String
    var trackId: String
    var title: String
    var artist: String
    var album: String
    var durationSecs: Double
    var cueStart: Double?
    var cueEnd: Double?
    var id: String { "\(path)#\(trackId)#\(cueStart ?? -1)" }

    enum CodingKeys: String, CodingKey {
        case path, title, artist, album
        case trackId = "track_id"
        case durationSecs = "duration_secs"
        case cueStart = "cue_start"
        case cueEnd = "cue_end"
    }
}

struct PlayerStatus: Codable {
    var playing: Bool
    var title: String
    var artist: String
    var album: String
    var path: String
    var positionSecs: Double
    var durationSecs: Double
    var outputRate: UInt32
    var sourceRate: UInt32
    var message: String
    var lyric: String

    enum CodingKeys: String, CodingKey {
        case playing, title, artist, album, path, message, lyric
        case positionSecs = "position_secs"
        case durationSecs = "duration_secs"
        case outputRate = "output_rate"
        case sourceRate = "source_rate"
    }

    static let empty = PlayerStatus(
        playing: false, title: "", artist: "", album: "", path: "",
        positionSecs: 0, durationSecs: 0, outputRate: 0, sourceRate: 0,
        message: "", lyric: ""
    )
}

struct LyricLine: Codable, Identifiable {
    var time: Double
    var text: String
    var id: String { "\(time)-\(text)" }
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

    static func list(_ path: String) -> String {
        path.withCString { take(chifi_list($0)) }
    }

    static func scan(_ folder: String) -> String {
        folder.withCString { take(chifi_scan($0)) }
    }

    static func library() -> String { take(chifi_library()) }
    static func prepare(_ index: Int) -> String { take(chifi_prepare(UInt32(index))) }
    static func play(_ index: Int) -> String { take(chifi_play(UInt32(index))) }
    static func next() -> String { take(chifi_next()) }
    static func previous() -> String { take(chifi_previous()) }
    static func seek(_ secs: Double) -> String { take(chifi_seek(secs)) }
    static func status() -> String { take(chifi_status()) }
    static func lyrics() -> String { take(chifi_lyrics()) }

    static func decodeList<T: Decodable>(_ json: String) -> T? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }
}
