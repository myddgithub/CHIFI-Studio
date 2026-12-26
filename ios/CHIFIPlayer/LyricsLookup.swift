import Foundation

enum LyricsSource: String, CaseIterable, Identifiable {
    case auto
    case lrclib
    case netease
    case qq
    case kugou
    case kuwo
    case lyricsOvh

    var id: String { rawValue }

    var title: String {
        switch self {
        case .auto: return "自动（全部来源）"
        case .lrclib: return "LRCLIB"
        case .netease: return "网易云音乐"
        case .qq: return "QQ 音乐"
        case .kugou: return "酷狗音乐"
        case .kuwo: return "酷我音乐"
        case .lyricsOvh: return "lyrics.ovh"
        }
    }
}

enum LyricsLookup {
    static func fetch(title: String, artist: String, album: String, duration: Double, source: LyricsSource) async -> [LyricLine] {
        let sources: [LyricsSource] = source == .auto
            ? [.lrclib, .netease, .qq, .kugou, .kuwo, .lyricsOvh]
            : [source]
        for item in sources {
            let lines = await fetchOne(item, title: title, artist: artist, album: album, duration: duration)
            if !lines.isEmpty { return lines }
        }
        return []
    }

    private static func fetchOne(_ source: LyricsSource, title: String, artist: String, album: String, duration: Double) async -> [LyricLine] {
        switch source {
        case .auto: return []
        case .lrclib: return await lrclib(title: title, artist: artist, album: album, duration: duration)
        case .netease: return await netease(title: title, artist: artist)
        case .qq: return await qq(title: title, artist: artist)
        case .kugou: return await kugou(title: title, artist: artist, duration: duration)
        case .kuwo: return await kuwo(title: title, artist: artist)
        case .lyricsOvh: return await lyricsOvh(title: title, artist: artist)
        }
    }

    static func parseLyrics(_ text: String) -> [LyricLine] {
        var lines: [LyricLine] = []
        for raw in text.split(whereSeparator: \.isNewline) {
            let line = String(raw)
            if let match = line.range(of: #"\[(\d+):(\d+(?:\.\d+)?)\]"#, options: .regularExpression) {
                let stamp = String(line[match]).dropFirst().dropLast()
                let parts = stamp.split(separator: ":")
                let time = (Double(parts.first ?? "0") ?? 0) * 60 + (Double(parts.last ?? "0") ?? 0)
                let lyric = line[match.upperBound...].trimmingCharacters(in: .whitespaces)
                if !lyric.isEmpty {
                    lines.append(LyricLine(time: time, text: unescape(lyric)))
                }
            } else if !line.trimmingCharacters(in: .whitespaces).isEmpty && !line.hasPrefix("[") {
                lines.append(LyricLine(time: Double(lines.count), text: unescape(line)))
            }
        }
        return lines.sorted { $0.time < $1.time }
    }

    private static func lrclib(title: String, artist: String, album: String, duration: Double) async -> [LyricLine] {
        var components = URLComponents(string: "https://lrclib.net/api/get")
        components?.queryItems = [
            URLQueryItem(name: "track_name", value: title),
            URLQueryItem(name: "artist_name", value: artist),
            URLQueryItem(name: "album_name", value: album),
            URLQueryItem(name: "duration", value: duration > 0 ? String(Int(duration.rounded())) : nil),
        ]
        if let url = components?.url, let object = await jsonObject(url) as? [String: Any] {
            let lines = linesFromLrclib(object)
            if !lines.isEmpty { return lines }
        }
        var search = URLComponents(string: "https://lrclib.net/api/search")
        search?.queryItems = [URLQueryItem(name: "q", value: query(title, artist))]
        guard let url = search?.url, let hits = await jsonObject(url) as? [[String: Any]] else { return [] }
        for hit in hits {
            let lines = linesFromLrclib(hit)
            if !lines.isEmpty { return lines }
        }
        return []
    }

    private static func linesFromLrclib(_ object: [String: Any]) -> [LyricLine] {
        let synced = (object["syncedLyrics"] as? String) ?? ""
        let plain = (object["plainLyrics"] as? String) ?? ""
        return parseLyrics(synced.isEmpty ? plain : synced)
    }

    private static func netease(title: String, artist: String) async -> [LyricLine] {
        var components = URLComponents(string: "https://music.163.com/api/cloudsearch/pc")
        components?.queryItems = [
            URLQueryItem(name: "s", value: query(title, artist)),
            URLQueryItem(name: "type", value: "1"),
            URLQueryItem(name: "limit", value: "10"),
            URLQueryItem(name: "offset", value: "0"),
        ]
        guard let url = components?.url,
              let object = await jsonObject(url, referer: "https://music.163.com/") as? [String: Any],
              let result = object["result"] as? [String: Any],
              let songs = result["songs"] as? [[String: Any]] else { return [] }
        for song in songs.prefix(3) {
            guard let id = song["id"] as? Int ?? (song["id"] as? NSNumber)?.intValue else { continue }
            guard let lyricURL = URL(string: "https://music.163.com/api/song/lyric?id=\(id)&lv=1&kv=1&tv=-1"),
                  let body = await jsonObject(lyricURL, referer: "https://music.163.com/") as? [String: Any],
                  let lrc = body["lrc"] as? [String: Any],
                  let text = lrc["lyric"] as? String else { continue }
            let lines = parseLyrics(text)
            if !lines.isEmpty { return lines }
        }
        return []
    }

    private static func qq(title: String, artist: String) async -> [LyricLine] {
        var components = URLComponents(string: "https://c.y.qq.com/soso/fcgi-bin/client_search_cp")
        components?.queryItems = [
            URLQueryItem(name: "w", value: query(title, artist)),
            URLQueryItem(name: "format", value: "json"),
            URLQueryItem(name: "p", value: "1"),
            URLQueryItem(name: "n", value: "10"),
            URLQueryItem(name: "cr", value: "1"),
        ]
        guard let url = components?.url,
              let object = await jsonObject(url, referer: "https://y.qq.com/") as? [String: Any],
              let data = object["data"] as? [String: Any],
              let song = data["song"] as? [String: Any],
              let list = song["list"] as? [[String: Any]] else { return [] }
        for item in list.prefix(3) {
            guard let mid = item["songmid"] as? String, !mid.isEmpty else { continue }
            var lyric = URLComponents(string: "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
            lyric?.queryItems = [
                URLQueryItem(name: "songmid", value: mid),
                URLQueryItem(name: "g_tk", value: "5381"),
                URLQueryItem(name: "format", value: "json"),
                URLQueryItem(name: "inCharset", value: "utf8"),
                URLQueryItem(name: "outCharset", value: "utf-8"),
                URLQueryItem(name: "nobase64", value: "1"),
            ]
            guard let lyricURL = lyric?.url,
                  let body = await jsonObject(lyricURL, referer: "https://y.qq.com/portal/player.html") as? [String: Any],
                  let text = body["lyric"] as? String else { continue }
            let lines = parseLyrics(text)
            if !lines.isEmpty { return lines }
        }
        return []
    }

    private static func kugou(title: String, artist: String, duration: Double) async -> [LyricLine] {
        var components = URLComponents(string: "https://songsearch.kugou.com/song_search_v2")
        components?.queryItems = [
            URLQueryItem(name: "keyword", value: query(title, artist)),
            URLQueryItem(name: "page", value: "1"),
            URLQueryItem(name: "pagesize", value: "10"),
            URLQueryItem(name: "userid", value: "-1"),
            URLQueryItem(name: "platform", value: "WebFilter"),
            URLQueryItem(name: "filter", value: "2"),
            URLQueryItem(name: "iscorrection", value: "1"),
            URLQueryItem(name: "privilege_filter", value: "0"),
        ]
        guard let url = components?.url,
              let object = await jsonObject(url, referer: "https://www.kugou.com/") as? [String: Any],
              let data = object["data"] as? [String: Any],
              let songs = data["lists"] as? [[String: Any]] else { return [] }
        for song in songs.prefix(3) {
            let hash = ((song["FileHash"] as? String)?.isEmpty == false ? song["FileHash"] as? String : song["HQFileHash"] as? String) ?? ""
            let keyword = artist.isEmpty ? title : "\(artist) - \(title)"
            let durationMs = Int(((song["Duration"] as? Double) ?? duration) * 1000)
            var search = URLComponents(string: "https://krcs.kugou.com/search")
            search?.queryItems = [
                URLQueryItem(name: "ver", value: "1"),
                URLQueryItem(name: "man", value: "yes"),
                URLQueryItem(name: "client", value: "mobi"),
                URLQueryItem(name: "keyword", value: keyword),
                URLQueryItem(name: "duration", value: String(durationMs)),
                URLQueryItem(name: "hash", value: hash.isEmpty ? nil : hash),
            ]
            guard let searchURL = search?.url,
                  let found = await jsonObject(searchURL, referer: "https://www.kugou.com/") as? [String: Any],
                  let candidates = found["candidates"] as? [[String: Any]] else { continue }
            for candidate in candidates.prefix(2) {
                let id = stringValue(candidate["id"])
                let key = stringValue(candidate["accesskey"])
                guard !id.isEmpty, !key.isEmpty else { continue }
                var download = URLComponents(string: "https://lyrics.kugou.com/download")
                download?.queryItems = [
                    URLQueryItem(name: "ver", value: "1"),
                    URLQueryItem(name: "client", value: "pc"),
                    URLQueryItem(name: "id", value: id),
                    URLQueryItem(name: "accesskey", value: key),
                    URLQueryItem(name: "fmt", value: "lrc"),
                    URLQueryItem(name: "charset", value: "utf8"),
                ]
                guard let downloadURL = download?.url,
                      let body = await jsonObject(downloadURL, referer: "https://www.kugou.com/") as? [String: Any],
                      (body["contenttype"] as? Int) != 0,
                      let encoded = body["content"] as? String,
                      let data = Data(base64Encoded: encoded.trimmingCharacters(in: .whitespacesAndNewlines)),
                      let text = String(data: data, encoding: .utf8) else { continue }
                let lines = parseLyrics(text)
                if !lines.isEmpty { return lines }
            }
        }
        return []
    }

    private static func kuwo(title: String, artist: String) async -> [LyricLine] {
        var components = URLComponents(string: "https://search.kuwo.cn/r.s")
        components?.queryItems = [
            URLQueryItem(name: "client", value: "kt"),
            URLQueryItem(name: "all", value: query(title, artist)),
            URLQueryItem(name: "pn", value: "0"),
            URLQueryItem(name: "rn", value: "10"),
            URLQueryItem(name: "uid", value: "0"),
            URLQueryItem(name: "ver", value: "kwplayer_ar_9.2.2.1"),
            URLQueryItem(name: "vipver", value: "1"),
            URLQueryItem(name: "show_copyright_off", value: "1"),
            URLQueryItem(name: "newver", value: "1"),
            URLQueryItem(name: "ft", value: "music"),
            URLQueryItem(name: "cluster", value: "0"),
            URLQueryItem(name: "strategy", value: "2012"),
            URLQueryItem(name: "encoding", value: "utf8"),
            URLQueryItem(name: "rformat", value: "json"),
            URLQueryItem(name: "vermerge", value: "1"),
            URLQueryItem(name: "mobi", value: "1"),
        ]
        guard let url = components?.url, let text = await string(url) else { return [] }
        let object = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any]
            ?? (try? JSONSerialization.jsonObject(with: Data(text.replacingOccurrences(of: "'", with: "\"").utf8))) as? [String: Any]
        guard let songs = object?["abslist"] as? [[String: Any]] else { return [] }
        for song in songs.prefix(3) {
            let rid = stringValue(song["DC_TARGETID"])
            guard !rid.isEmpty,
                  let lyricURL = URL(string: "https://m.kuwo.cn/newh5/singles/songinfoandlrc?musicId=\(rid)"),
                  let body = await jsonObject(lyricURL, referer: "https://m.kuwo.cn/") as? [String: Any],
                  let data = body["data"] as? [String: Any] else { continue }
            if let list = data["lrclist"] as? [[String: Any]] {
                let lines = list.compactMap { row -> LyricLine? in
                    let lyric = unescape((row["lineLyric"] as? String) ?? "").trimmingCharacters(in: .whitespaces)
                    guard !lyric.isEmpty, let time = Double((row["time"] as? String) ?? "") else { return nil }
                    return LyricLine(time: time, text: lyric)
                }
                if !lines.isEmpty { return lines.sorted { $0.time < $1.time } }
            }
            if let lyric = data["lyric"] as? String {
                let lines = parseLyrics(lyric)
                if !lines.isEmpty { return lines }
            }
        }
        return []
    }

    private static func lyricsOvh(title: String, artist: String) async -> [LyricLine] {
        guard !artist.trimmingCharacters(in: .whitespaces).isEmpty else { return [] }
        let encodedArtist = artist.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? artist
        let encodedTitle = title.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? title
        guard let url = URL(string: "https://api.lyrics.ovh/v1/\(encodedArtist)/\(encodedTitle)"),
              let object = await jsonObject(url) as? [String: Any],
              let text = object["lyrics"] as? String else { return [] }
        return parseLyrics(text)
    }

    private static func query(_ title: String, _ artist: String) -> String {
        artist.isEmpty ? title : "\(artist) \(title)"
    }

    private static func jsonObject(_ url: URL, referer: String? = nil) async -> Any? {
        guard let text = await string(url, referer: referer) else { return nil }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let jsonText: String
        if let start = trimmed.firstIndex(of: "{") ?? trimmed.firstIndex(of: "["),
           let end = trimmed.lastIndex(of: "}") ?? trimmed.lastIndex(of: "]") {
            jsonText = String(trimmed[start...end])
        } else {
            jsonText = trimmed
        }
        return try? JSONSerialization.jsonObject(with: Data(jsonText.utf8))
    }

    private static func string(_ url: URL, referer: String? = nil) async -> String? {
        var request = URLRequest(url: url)
        request.setValue("CHIFI-Studio iPhone", forHTTPHeaderField: "User-Agent")
        if let referer {
            request.setValue(referer, forHTTPHeaderField: "Referer")
        }
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            return nil
        }
        return String(data: data, encoding: .utf8) ?? String(data: data, encoding: .isoLatin1)
    }

    private static func stringValue(_ value: Any?) -> String {
        if let text = value as? String { return text }
        if let number = value as? NSNumber { return number.stringValue }
        return ""
    }

    private static func unescape(_ text: String) -> String {
        text.replacingOccurrences(of: "&apos;", with: "'")
            .replacingOccurrences(of: "&#39;", with: "'")
            .replacingOccurrences(of: "&quot;", with: "\"")
            .replacingOccurrences(of: "&amp;", with: "&")
            .replacingOccurrences(of: "&lt;", with: "<")
            .replacingOccurrences(of: "&gt;", with: ">")
    }
}

struct AlbumHit: Identifiable, Hashable {
    var source: String
    var artist: String
    var album: String
    var year: String
    var lookup: String
    var id: String { lookup.isEmpty ? "\(source)|\(artist)|\(album)" : lookup }
}

struct AlbumTrackMeta: Hashable {
    var number: Int
    var title: String
    var artist: String
}

enum AlbumLookup {
    static func search(artist: String, album: String) async -> [AlbumHit] {
        var hits = await itunesAlbums(artist: artist, album: album)
        if hits.count < 4 {
            for hit in await deezerAlbums(artist: artist, album: album) {
                if hits.contains(where: { $0.album.caseInsensitiveCompare(hit.album) == .orderedSame && $0.artist.caseInsensitiveCompare(hit.artist) == .orderedSame }) {
                    continue
                }
                hits.append(hit)
            }
        }
        return Array(hits.prefix(8))
    }

    static func tracks(for hit: AlbumHit) async -> [AlbumTrackMeta] {
        if hit.lookup.hasPrefix("itunes:") {
            return await itunesTracks(String(hit.lookup.dropFirst(7)))
        }
        if hit.lookup.hasPrefix("deezer:") {
            return await deezerTracks(String(hit.lookup.dropFirst(7)))
        }
        return []
    }

    private static func itunesAlbums(artist: String, album: String) async -> [AlbumHit] {
        let term = [artist, album].filter { !$0.isEmpty }.joined(separator: " ")
        var components = URLComponents(string: "https://itunes.apple.com/search")
        components?.queryItems = [
            URLQueryItem(name: "term", value: term),
            URLQueryItem(name: "entity", value: "album"),
            URLQueryItem(name: "limit", value: "8"),
        ]
        guard let url = components?.url,
              let object = await json(url) as? [String: Any],
              let results = object["results"] as? [[String: Any]] else { return [] }
        return results.compactMap { row in
            let name = (row["collectionName"] as? String) ?? ""
            guard !name.isEmpty else { return nil }
            let id = (row["collectionId"] as? Int).map(String.init) ?? ""
            let date = (row["releaseDate"] as? String) ?? ""
            return AlbumHit(
                source: "iTunes",
                artist: (row["artistName"] as? String) ?? "",
                album: name,
                year: String(date.prefix(4)),
                lookup: id.isEmpty ? "" : "itunes:\(id)"
            )
        }
    }

    private static func itunesTracks(_ id: String) async -> [AlbumTrackMeta] {
        var components = URLComponents(string: "https://itunes.apple.com/lookup")
        components?.queryItems = [
            URLQueryItem(name: "id", value: id),
            URLQueryItem(name: "entity", value: "song"),
            URLQueryItem(name: "limit", value: "200"),
        ]
        guard let url = components?.url,
              let object = await json(url) as? [String: Any],
              let results = object["results"] as? [[String: Any]] else { return [] }
        return results.compactMap { row in
            guard (row["wrapperType"] as? String) == "track" else { return nil }
            let title = (row["trackName"] as? String) ?? ""
            guard !title.isEmpty else { return nil }
            return AlbumTrackMeta(
                number: (row["trackNumber"] as? Int) ?? 0,
                title: title,
                artist: (row["artistName"] as? String) ?? ""
            )
        }
    }

    private static func deezerAlbums(artist: String, album: String) async -> [AlbumHit] {
        let q: String
        if artist.isEmpty {
            q = album
        } else if album.isEmpty {
            q = artist
        } else {
            q = "artist:\"\(artist)\" album:\"\(album)\""
        }
        var components = URLComponents(string: "https://api.deezer.com/search/album")
        components?.queryItems = [
            URLQueryItem(name: "q", value: q),
            URLQueryItem(name: "limit", value: "8"),
        ]
        guard let url = components?.url,
              let object = await json(url) as? [String: Any],
              let data = object["data"] as? [[String: Any]] else { return [] }
        return data.compactMap { row in
            let name = (row["title"] as? String) ?? ""
            guard !name.isEmpty else { return nil }
            let artistName = ((row["artist"] as? [String: Any])?["name"] as? String) ?? ""
            let id = (row["id"] as? Int).map(String.init) ?? ""
            return AlbumHit(source: "Deezer", artist: artistName, album: name, year: "", lookup: id.isEmpty ? "" : "deezer:\(id)")
        }
    }

    private static func deezerTracks(_ id: String) async -> [AlbumTrackMeta] {
        guard let url = URL(string: "https://api.deezer.com/album/\(id)/tracks?limit=200"),
              let object = await json(url) as? [String: Any],
              let data = object["data"] as? [[String: Any]] else { return [] }
        return data.enumerated().compactMap { offset, row in
            let title = (row["title"] as? String) ?? ""
            guard !title.isEmpty else { return nil }
            return AlbumTrackMeta(
                number: (row["track_position"] as? Int) ?? (offset + 1),
                title: title,
                artist: ((row["artist"] as? [String: Any])?["name"] as? String) ?? ""
            )
        }
    }

    private static func json(_ url: URL) async -> Any? {
        var request = URLRequest(url: url)
        request.setValue("CHIFI-Studio iPhone", forHTTPHeaderField: "User-Agent")
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            return nil
        }
        return try? JSONSerialization.jsonObject(with: data)
    }
}

enum PlaylistFile {
    static func parse(_ text: String, baseFolder: String) -> (paths: [String], remote: Int) {
        var paths: [String] = []
        var remote = 0
        for raw in text.split(whereSeparator: \.isNewline) {
            var line = String(raw).trimmingCharacters(in: .whitespacesAndNewlines)
            if line.hasPrefix("\u{feff}") { line.removeFirst() }
            if line.isEmpty || line.hasPrefix("#") { continue }
            if (line.hasPrefix("\"") && line.hasSuffix("\"")) || (line.hasPrefix("'") && line.hasSuffix("'")) {
                line = String(line.dropFirst().dropLast())
            }
            if line.contains("://") && !line.lowercased().hasPrefix("file://") {
                remote += 1
                continue
            }
            if line.lowercased().hasPrefix("file://") {
                line = String(line.dropFirst(7))
            }
            line = line.removingPercentEncoding ?? line
            line = line.replacingOccurrences(of: "\\", with: "/")
            if line.hasPrefix("/") || line.contains(":/") {
                paths.append(line)
            } else if baseFolder.isEmpty {
                paths.append(line)
            } else {
                paths.append(baseFolder.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/" + line)
            }
        }
        return (paths, remote)
    }

    static func write(tracks: [LibraryTrack]) -> String {
        var out = "#EXTM3U\n"
        for track in tracks {
            let duration = track.durationSecs > 0 ? Int(track.durationSecs.rounded()) : -1
            let label = track.artist.isEmpty ? track.title : "\(track.artist) - \(track.title)"
            out += "#EXTINF:\(duration),\(label)\n"
            let prefix = [track.sourceHost, track.sourceShare].filter { !$0.isEmpty }.joined(separator: "/")
            out += prefix.isEmpty ? "\(track.path)\n" : "\(prefix)/\(track.path)\n"
        }
        return out
    }

    static func decode(_ data: Data) -> String {
        if let text = String(data: data, encoding: .utf8) { return text }
        let gb = String.Encoding(rawValue: CFStringConvertEncodingToNSStringEncoding(CFStringEncoding(CFStringEncodings.GB_18030_2000.rawValue)))
        return String(data: data, encoding: gb) ?? String(decoding: data, as: UTF8.self)
    }
}
