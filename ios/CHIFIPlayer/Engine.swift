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
    var message: String
    var lyric: String

    enum CodingKeys: String, CodingKey {
        case playing, title, artist, album, path, host, share, message, lyric
        case positionSecs = "position_secs"
        case durationSecs = "duration_secs"
        case outputRate = "output_rate"
        case sourceRate = "source_rate"
    }

    static let empty = PlayerStatus(
        playing: false, title: "", artist: "", album: "", path: "",
        host: "", share: "",
        positionSecs: 0, durationSecs: 0, outputRate: 0, sourceRate: 0,
        message: "", lyric: ""
    )
}

struct LyricLine: Codable, Identifiable {
    var time: Double
    var text: String
    var id: String { "\(time)-\(text)" }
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

    static func decodeList<T: Decodable>(_ json: String) -> T? {
        guard let data = json.data(using: .utf8) else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }
}
