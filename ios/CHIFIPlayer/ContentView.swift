import SwiftUI
import UIKit
import UniformTypeIdentifiers

struct ContentView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        TabView {
            NavigationStack { ConnectView() }
                .tabItem { Label("连接", systemImage: "externaldrive.connected.to.line.below") }
            NavigationStack { LibraryView() }
                .environmentObject(model.playback)
                .environmentObject(model.currentTrack)
                .tabItem { Label("曲库", systemImage: "music.note.list") }
            NavigationStack { NowPlayingView() }
                .environmentObject(model.playback)
                .tabItem { Label("播放", systemImage: "play.circle") }
            NavigationStack { SettingsView() }
                .tabItem { Label("设置", systemImage: "slider.horizontal.3") }
        }
    }
}

struct ConnectView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        Form {
            if !model.sources.isEmpty {
                Section("已保存的位置") {
                    ForEach(model.sources) { source in
                        Button {
                            hideKeyboard()
                            model.connect(source)
                        } label: {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(source.title)
                                    .foregroundStyle(.primary)
                                Text(source.user.isEmpty ? "Guest" : source.user)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .disabled(model.busy)
                    }
                }
            }
            Section("NAS") {
                TextField("地址，例如 192.168.1.8", text: $model.host)
                    .textInputAutocapitalization(.never)
                    .keyboardType(.URL)
                TextField("共享名", text: $model.share)
                    .textInputAutocapitalization(.never)
                TextField("用户名，留空则用 Guest", text: $model.user)
                    .textInputAutocapitalization(.never)
                SecureField("密码", text: $model.password)
                TextField("起始文件夹，可留空", text: $model.root)
                    .textInputAutocapitalization(.never)
            }
            Section {
                Button(model.busy && !model.scanning ? "正在连接…" : "连接") {
                    hideKeyboard()
                    model.connect()
                }
                .disabled(model.host.isEmpty || model.share.isEmpty || model.busy)
            }
            if model.connected {
                Section("浏览") {
                    Text(model.folder.isEmpty ? "/" : model.folder)
                        .foregroundStyle(.secondary)
                    if !model.folder.isEmpty {
                        Button("上一级") {
                            let parent = model.folder.split(separator: "/").dropLast().joined(separator: "/")
                            model.browse(parent)
                        }
                    }
                    ForEach(model.items) { item in
                        if item.isDir {
                            Button(item.name) { model.browse(item.path) }
                        } else if item.name.lowercased().hasSuffix(".m3u") || item.name.lowercased().hasSuffix(".m3u8") {
                            Button(item.name) { model.openNasPlaylist(item.path) }
                        } else {
                            Text(item.name).foregroundStyle(.secondary)
                        }
                    }
                    Button(model.scanning ? "正在导入…" : "导入文件夹") {
                        hideKeyboard()
                        model.scanCurrentFolder()
                    }
                        .disabled(model.busy)
                }
            }
            if !model.statusText.isEmpty {
                Section { Text(model.statusText).foregroundStyle(.secondary) }
            }
            if !model.errorText.isEmpty {
                Section { Text(model.errorText).foregroundStyle(.red) }
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 8) {
                    Image("Logo")
                        .resizable()
                        .scaledToFit()
                        .frame(width: 28, height: 28)
                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                        .accessibilityHidden(true)
                    Text("CHIFI")
                        .font(.headline)
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel("CHIFI")
            }
            ToolbarItemGroup(placement: .keyboard) {
                Spacer()
                Button("完成") { hideKeyboard() }
            }
        }
    }
}

private func hideKeyboard() {
    UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
}

struct LibraryView: View {
    @EnvironmentObject private var model: PlayerModel
    @State private var query = ""
    @State private var importingPlaylist = false

    var body: some View {
        Group {
            if model.tracks.isEmpty {
                Text("先连接 NAS，再导入文件夹。不同地址或共享可以分别登录导入，曲库会一起保留，播放时会打开对应位置。")
                    .foregroundStyle(.secondary)
                    .padding()
            } else if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                TrackListView(title: "搜索", indexes: model.searchIndexes(query))
            } else {
                List {
                    Section {
                        NavigationLink {
                            TrackListView(title: "全部音乐", indexes: Array(model.tracks.indices))
                        } label: {
                            libraryRow("全部音乐", count: model.tracks.count, icon: "music.note.list")
                        }
                        NavigationLink {
                            TrackListView(title: "最爱", indexes: model.favoriteIndexes)
                        } label: {
                            libraryRow("最爱", count: model.favoriteIndexes.count, icon: "star")
                        }
                        NavigationLink {
                            TrackListView(title: "最近播放", indexes: model.recentIndexes)
                        } label: {
                            libraryRow("最近播放", count: model.recentIndexes.count, icon: "clock")
                        }
                        NavigationLink {
                            TrackListView(title: "高分", indexes: model.ratedIndexes)
                        } label: {
                            libraryRow("高分", count: model.ratedIndexes.count, icon: "star.leadinghalf.filled")
                        }
                        NavigationLink {
                            PlaylistListView()
                        } label: {
                            libraryRow("播放列表", count: model.playlists.count, icon: "music.note.list")
                        }
                        NavigationLink {
                            ArtistListView()
                        } label: {
                            libraryRow("艺术家", count: model.artistNames.count, icon: "music.mic")
                        }
                        NavigationLink {
                            AlbumListView()
                        } label: {
                            libraryRow("专辑", count: model.albumGroups.count, icon: "square.stack")
                        }
                    }
                    Section("文件夹") {
                        ForEach(model.folderTree) { node in
                            NavigationLink {
                                FolderBrowserView(path: node.path, title: node.name)
                            } label: {
                                libraryRow(node.name, count: node.trackCount, icon: "folder")
                            }
                        }
                    }
                }
            }
        }
        .searchable(text: $query, prompt: "搜索曲名、艺术家、专辑")
        .navigationTitle("曲库")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("打开列表") { importingPlaylist = true }
            }
        }
        .fileImporter(isPresented: $importingPlaylist, allowedContentTypes: [.plainText, UTType(filenameExtension: "m3u") ?? .data, UTType(filenameExtension: "m3u8") ?? .data]) { result in
            if case .success(let url) = result {
                model.importPlaylistFile(url)
            }
        }
    }

    private func libraryRow(_ title: String, count: Int, icon: String) -> some View {
        HStack {
            Label(title, systemImage: icon)
            Spacer()
            Text("\(count)")
                .foregroundStyle(.secondary)
                .font(.caption.monospacedDigit())
        }
    }
}

struct FolderBrowserView: View {
    @EnvironmentObject private var model: PlayerModel
    let path: String
    let title: String
    @State private var confirmRemove = false

    private var node: FolderNode? {
        findNode(model.folderTree, path: path)
    }

    var body: some View {
        List {
            if let children = node?.children, !children.isEmpty {
                Section("文件夹") {
                    ForEach(children) { child in
                        NavigationLink {
                            FolderBrowserView(path: child.path, title: child.name)
                        } label: {
                            HStack {
                                Label(child.name, systemImage: "folder")
                                Spacer()
                                Text("\(child.trackCount)")
                                    .foregroundStyle(.secondary)
                                    .font(.caption.monospacedDigit())
                            }
                        }
                    }
                }
            }
            let direct = model.indexes(directInFolder: path)
            let folderQueue = model.indexes(inFolder: path)
            if !direct.isEmpty {
                Section("曲目") {
                    ForEach(direct, id: \.self) { index in
                        TrackRow(index: index, queue: folderQueue)
                    }
                }
            }
        }
        .navigationTitle(title)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("播放") {
                        let indexes = model.indexes(inFolder: path)
                        if !indexes.isEmpty {
                            model.playQueue(indexes, start: 0)
                        }
                    }
                    Button("加入队列") {
                        model.queueFolder(path)
                    }
                    Button("保存为播放列表") {
                        model.savePlaylist(name: title, indexes: model.indexes(inFolder: path))
                    }
                    PlaylistShareButton(name: title, indexes: model.indexes(inFolder: path), title: "导出播放列表文件")
                    Button("刷新此文件夹") {
                        model.refreshFolder(path)
                    }
                    Button("从曲库移除此文件夹", role: .destructive) {
                        confirmRemove = true
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .disabled(model.indexes(inFolder: path).isEmpty || model.busy)
            }
        }
        .confirmationDialog("从曲库移除这个文件夹？文件仍留在 NAS 上。", isPresented: $confirmRemove, titleVisibility: .visible) {
            Button("从曲库移除", role: .destructive) {
                model.removeFolder(path)
            }
        }
    }

    private func findNode(_ nodes: [FolderNode], path: String) -> FolderNode? {
        for node in nodes {
            if node.path == path { return node }
            if let found = findNode(node.children, path: path) { return found }
        }
        return nil
    }
}

struct ArtistListView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        List(model.artistNames, id: \.self) { artist in
            NavigationLink {
                TrackListView(title: artist, indexes: model.indexes(artist: artist))
            } label: {
                HStack {
                    Text(artist)
                    Spacer()
                    Text("\(model.artistCounts[artist] ?? 0)")
                        .foregroundStyle(.secondary)
                        .font(.caption.monospacedDigit())
                }
            }
        }
        .navigationTitle("艺术家")
    }
}

struct AlbumListView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        List {
            ForEach(model.albumGroups, id: \.self) { group in
                NavigationLink {
                    TrackListView(
                        title: group.album,
                        indexes: model.indexes(album: group.album, artist: group.artist),
                        albumArtist: group.artist,
                        albumName: group.album
                    )
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(group.album)
                        Text(group.artist)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .navigationTitle("专辑")
    }
}

struct TrackListView: View {
    @EnvironmentObject private var model: PlayerModel
    let title: String
    let indexes: [Int]
    var albumArtist: String = ""
    var albumName: String = ""
    @State private var showAlbumMeta = false

    var body: some View {
        List {
            if indexes.isEmpty {
                Text(title == "最爱" ? "暂无加星曲目；在曲目上点星号即可加入最爱" : "这里没有曲目")
                    .foregroundStyle(.secondary)
            }
            ForEach(Array(indexes.enumerated()), id: \.element) { _, index in
                TrackRow(index: index, queue: indexes)
            }
        }
        .navigationTitle(title)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                HStack {
                    if !albumName.isEmpty {
                        Button {
                            model.toggleAlbumFavorite(artist: albumArtist, album: albumName)
                        } label: {
                            Image(systemName: albumAllFavorite ? "star.fill" : "star")
                        }
                    }
                    Button("播放") {
                        if !indexes.isEmpty {
                            model.playQueue(indexes, start: 0)
                        }
                    }
                    .disabled(indexes.isEmpty)
                    Button("保存列表") {
                        model.savePlaylist(name: title, indexes: indexes)
                    }
                    .disabled(indexes.isEmpty)
                    PlaylistShareButton(name: title, indexes: indexes)
                }
            }
        }
        .toolbar {
            if !albumName.isEmpty {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        ForEach(1...5, id: \.self) { stars in
                            Button("\(stars) 星") {
                                model.setAlbumRating(artist: albumArtist, album: albumName, stars: stars)
                            }
                        }
                        Button("检索并保存专辑元数据") { showAlbumMeta = true }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                }
            }
        }
        .sheet(isPresented: $showAlbumMeta) {
            AlbumMetaView(artist: albumArtist, album: albumName)
        }
    }

    private var albumAllFavorite: Bool {
        !indexes.isEmpty && indexes.allSatisfy { model.tracks.indices.contains($0) && model.isFavorite(model.tracks[$0]) }
    }
}

struct TrackRow: View {
    @EnvironmentObject private var model: PlayerModel
    @EnvironmentObject private var currentTrack: CurrentTrackMarker
    let index: Int
    let queue: [Int]
    @State private var showEdit = false
    @State private var editTitle = ""
    @State private var editArtist = ""
    @State private var locatePath: String?

    var body: some View {
        if model.tracks.indices.contains(index) {
            let track = model.tracks[index]
            let isCurrent = currentTrack.key == PlayerModel.trackKey(
                host: track.host,
                share: track.share,
                path: track.path
            )
            HStack(alignment: .top, spacing: 10) {
                Button {
                    if let start = queue.firstIndex(of: index) {
                        model.playQueue(queue, start: start)
                    }
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(track.title)
                            .foregroundStyle(isCurrent ? Color.accentColor : Color.primary)
                        Text([track.artist, track.album].filter { !$0.isEmpty }.joined(separator: " · "))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                Button {
                    model.toggleFavorite(track)
                } label: {
                    Image(systemName: model.isFavorite(track) ? "star.fill" : "star")
                        .foregroundStyle(model.isFavorite(track) ? Color.yellow : Color.secondary)
                }
                .buttonStyle(.borderless)
                if model.rating(for: track) > 0 {
                    Text("\(model.rating(for: track))★")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .contextMenu {
                Button("下一首播放") { model.playNext(index) }
                Button("加入队列") { model.appendQueue(index) }
                Button("修改标题和艺人") {
                    editTitle = track.title
                    editArtist = track.artist
                    showEdit = true
                }
                Menu("评分") {
                    ForEach(1...5, id: \.self) { stars in
                        Button("\(stars) 星") { model.setRating(track, stars: stars) }
                    }
                    Button("清除评分") { model.setRating(track, stars: 0) }
                }
                Button("在文件夹中显示") { locatePath = model.libraryFolderPath(for: track) }
                Button("Google 检索曲目") { openGoogle(track) }
                Button("从曲库移除", role: .destructive) { model.removeTracks([index]) }
            }
            .sheet(isPresented: $showEdit) {
                NavigationStack {
                    Form {
                        TextField("标题", text: $editTitle)
                        TextField("艺人", text: $editArtist)
                        Text("只改曲库里显示的标题和艺人，不改音频文件。")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .navigationTitle("修改播放列表")
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("关闭") { showEdit = false }
                        }
                        ToolbarItem(placement: .confirmationAction) {
                            Button("保存") {
                                model.updateTracksMeta([index], title: editTitle, artist: editArtist, album: "")
                                showEdit = false
                            }
                        }
                    }
                }
            }
            .sheet(isPresented: Binding(get: { locatePath != nil }, set: { if !$0 { locatePath = nil } })) {
                if let locatePath {
                    NavigationStack {
                        FolderBrowserView(path: locatePath, title: locatePath.split(separator: "/").last.map(String.init) ?? locatePath)
                    }
                }
            }
        }
    }

    private func openGoogle(_ track: LibraryTrack) {
        let query = [track.title, track.artist].filter { !$0.isEmpty }.joined(separator: " ")
        guard !query.isEmpty,
              let encoded = query.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed),
              let url = URL(string: "https://www.google.com/search?q=\(encoded)") else { return }
        UIApplication.shared.open(url)
    }
}

struct NowPlayingView: View {
    @EnvironmentObject private var model: PlayerModel
    @EnvironmentObject private var playback: PlaybackState
    @State private var dragging = false
    @State private var scrub: Double = 0
    @State private var showQueue = false
    @State private var showLyricSearch = false
    @State private var lyricTitle = ""
    @State private var lyricArtist = ""
    @State private var lyricSource = LyricsSource.auto
    @AppStorage("player.lyricsFocus") private var lyricsFocus = false

    var body: some View {
        VStack(spacing: lyricsFocus ? 8 : 12) {
            if !lyricsFocus {
                if let cover = playback.coverImage {
                    Image(uiImage: cover)
                        .resizable()
                        .scaledToFit()
                        .frame(maxHeight: 180)
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                }
                Text(playback.status.title.isEmpty ? "还没有在播放" : playback.status.title)
                    .font(.title2)
                    .multilineTextAlignment(.center)
                Text([playback.status.artist, playback.status.album].filter { !$0.isEmpty }.joined(separator: " · "))
                    .foregroundStyle(.secondary)
                if let track = currentTrack {
                    HStack(spacing: 8) {
                        ForEach(1...5, id: \.self) { stars in
                            Button {
                                model.setRating(track, stars: model.rating(for: track) == stars ? 0 : stars)
                            } label: {
                                Image(systemName: model.rating(for: track) >= stars ? "star.fill" : "star")
                                    .foregroundStyle(model.rating(for: track) >= stars ? Color.yellow : Color.secondary)
                            }
                        }
                    }
                }
                if playback.status.outputRate > 0 {
                    Text("源 \(playback.status.sourceRate) Hz · 输出 \(playback.status.outputRate) Hz")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Slider(
                value: Binding(
                    get: { dragging ? scrub : playback.status.positionSecs },
                    set: { scrub = $0 }
                ),
                in: 0...max(playback.status.durationSecs, 0.1),
                onEditingChanged: { editing in
                    dragging = editing
                    if !editing { model.seek(scrub) }
                }
            )
            HStack {
                Text(clock(dragging ? scrub : playback.status.positionSecs))
                Spacer()
                Text(clock(playback.status.durationSecs))
            }
            .font(.caption.monospacedDigit())
            HStack(spacing: 28) {
                Button { model.seekBy(-10) } label: { Image(systemName: "gobackward.10") }
                Button { model.previous() } label: { Image(systemName: "backward.fill") }
                Button { model.togglePlay() } label: {
                    Image(systemName: playback.status.playing ? "pause.fill" : "play.fill")
                        .font(.largeTitle)
                }
                Button { model.next() } label: { Image(systemName: "forward.fill") }
                Button { model.seekBy(10) } label: { Image(systemName: "goforward.10") }
            }
            .font(.title2)
            HStack(spacing: 28) {
                Button {
                    model.shuffle.toggle()
                    model.applyShuffle()
                } label: {
                    Image(systemName: "shuffle")
                        .foregroundStyle(model.shuffle ? Color.accentColor : Color.secondary)
                }
                Button { model.cycleRepeat() } label: {
                    Image(systemName: repeatIcon)
                        .foregroundStyle(model.repeatMode == 0 ? Color.secondary : Color.accentColor)
                }
                Button { showQueue = true } label: {
                    Image(systemName: "list.bullet")
                }
                Button {
                    lyricTitle = playback.status.title
                    lyricArtist = playback.status.artist
                    lyricSource = model.lyricsSource
                    showLyricSearch = true
                } label: {
                    Image(systemName: "text.magnifyingglass")
                }
            }
            .font(.title3)
            lyricsControls
            lyricsPane
            if !model.errorText.isEmpty {
                Text(model.errorText).font(.caption).foregroundStyle(.red)
            }
        }
        .padding()
        .navigationTitle("正在播放")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button(lyricsFocus ? "显示信息" : "歌词模式") {
                    withAnimation(.easeInOut(duration: 0.2)) { lyricsFocus.toggle() }
                }
                .accessibilityHint(lyricsFocus ? "显示封面和歌曲信息" : "隐藏封面和歌曲信息，给歌词留出空间")
            }
        }
        .sheet(isPresented: $showLyricSearch) {
            NavigationStack {
                Form {
                    TextField("标题", text: $lyricTitle)
                    TextField("艺人", text: $lyricArtist)
                    Picker("来源", selection: $lyricSource) {
                        ForEach(LyricsSource.allCases) { source in
                            Text(source.title).tag(source)
                        }
                    }
                    Button("搜词") {
                        model.searchLyrics(title: lyricTitle, artist: lyricArtist, source: lyricSource)
                        showLyricSearch = false
                    }
                    .disabled(lyricTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .navigationTitle("自主搜词")
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("关闭") { showLyricSearch = false }
                    }
                }
            }
        }
        .sheet(isPresented: $showQueue) {
            NavigationStack {
                List {
                    ForEach(Array(playback.queueIndexes.enumerated()), id: \.offset) { offset, index in
                        if model.tracks.indices.contains(index) {
                            Button {
                                model.playQueue(playback.queueIndexes, start: offset)
                                showQueue = false
                            } label: {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(model.tracks[index].title)
                                        .foregroundStyle(playback.status.path == model.tracks[index].path ? Color.accentColor : Color.primary)
                                    Text(model.tracks[index].artist)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                    .onDelete { offsets in
                        for pos in offsets.sorted(by: >) {
                            model.removeQueue(at: pos)
                        }
                    }
                }
                .navigationTitle("播放队列")
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("关闭") { showQueue = false }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        HStack {
                            PlaylistShareButton(name: "queue", indexes: playback.queueIndexes)
                            Button("清空") { model.clearQueue() }
                                .disabled(playback.queueIndexes.isEmpty)
                        }
                    }
                }
            }
        }
    }

    private var currentTrack: LibraryTrack? {
        model.tracks.first {
            $0.path == playback.status.path
                && $0.sourceHost == (playback.status.host ?? "")
                && $0.sourceShare == (playback.status.share ?? "")
        } ?? model.tracks.first { $0.path == playback.status.path }
    }

    private var lyricsControls: some View {
        let offset = model.currentLyricsOffset
        let offsetLabel = abs(offset) < 0.05 ? "0.0s" : String(format: "%+.1fs", offset)
        return HStack(spacing: 12) {
            Button("A−") { model.changeLyricsFont(-1) }
            Text("\(Int(model.lyricsFontSize))")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
            Button("A+") { model.changeLyricsFont(1) }
            Spacer()
            Text("+0.5")
                .onTapGesture { model.nudgeLyricsOffset(0.5) }
                .onLongPressGesture { model.nudgeLyricsOffset(0.1) }
            Text(offsetLabel)
                .font(.caption.monospacedDigit())
                .foregroundStyle(abs(offset) < 0.05 ? Color.secondary : Color.accentColor)
            Text("−0.5")
                .onTapGesture { model.nudgeLyricsOffset(-0.5) }
                .onLongPressGesture { model.nudgeLyricsOffset(-0.1) }
            Button("↺") { model.resetLyricsOffset() }
        }
        .font(.caption)
        .disabled(playback.status.title.isEmpty)
    }

    private var lyricsPane: some View {
        let current = currentLyricIndex
        let inactive = min(model.lyricsFontSize + 1, 36)
        let active = min(inactive + 2, 38)
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 8) {
                    if playback.lyrics.isEmpty {
                        Text(playback.status.lyric.isEmpty ? "没有歌词" : playback.status.lyric)
                            .font(.system(size: inactive))
                            .foregroundStyle(.secondary)
                    }
                    ForEach(Array(playback.lyrics.enumerated()), id: \.offset) { index, line in
                        Group {
                            if index == current, !line.words.isEmpty {
                                Text(highlightedWords(line, size: active))
                            } else {
                                Text(line.text)
                                    .font(.system(size: index == current ? active : inactive))
                                    .foregroundStyle(index == current ? Color.primary : Color.secondary)
                                    .fontWeight(index == current ? .semibold : .regular)
                            }
                        }
                        .id(index)
                        .onTapGesture {
                            model.seek(max(0, line.time - model.currentLyricsOffset))
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .onChange(of: current) { _, index in
                guard let index else { return }
                withAnimation(.easeInOut(duration: 0.25)) {
                    proxy.scrollTo(index, anchor: .center)
                }
            }
            .onAppear {
                if let current {
                    proxy.scrollTo(current, anchor: .center)
                }
            }
        }
    }

    private var currentLyricIndex: Int? {
        let pos = lyricsPosition
        var found: Int?
        for (index, line) in playback.lyrics.enumerated() {
            if line.time <= pos + 0.05 {
                found = index
            } else {
                break
            }
        }
        return found
    }

    private var lyricsPosition: Double {
        max(0, playback.status.positionSecs + model.currentLyricsOffset)
    }

    private func highlightedWords(_ line: LyricLine, size: CGFloat) -> AttributedString {
        var output = AttributedString()
        let current = activeWordIndex(line)
        for (index, word) in line.words.enumerated() {
            var piece = AttributedString(word.text)
            if current == index {
                piece.foregroundColor = Color.accentColor
                piece.font = .system(size: size, weight: .bold)
            } else if word.time <= lyricsPosition + 0.02 {
                piece.foregroundColor = Color.primary
                piece.font = .system(size: size, weight: .semibold)
            } else {
                piece.foregroundColor = Color.secondary
                piece.font = .system(size: size)
            }
            output += piece
        }
        return output
    }

    private func activeWordIndex(_ line: LyricLine) -> Int? {
        guard !line.words.isEmpty else { return nil }
        var best = 0
        for (index, word) in line.words.enumerated() {
            if word.time <= lyricsPosition + 0.02 {
                best = index
            } else {
                break
            }
        }
        return best
    }

    private var repeatIcon: String {
        switch model.repeatMode {
        case 2: return "repeat.1"
        case 0: return "repeat"
        default: return "repeat"
        }
    }

    private func clock(_ secs: Double) -> String {
        let total = max(0, Int(secs.rounded()))
        return String(format: "%d:%02d", total / 60, total % 60)
    }
}

private struct SettingsVolumeSection: View {
    @EnvironmentObject private var model: PlayerModel
    @State private var draft: Float?

    var body: some View {
        Section("音量") {
            Slider(
                value: Binding(
                    get: { draft ?? model.volume },
                    set: { value in
                        draft = value
                        // Hear the change while dragging without publishing
                        // the whole library model on every movement.
                        model.previewVolume(value)
                    }
                ),
                in: 0...1,
                onEditingChanged: { editing in
                    guard !editing else { return }
                    let value = draft ?? model.volume
                    model.volume = value
                    model.applyVolume()
                    draft = nil
                }
            )
        }
    }
}

private struct SettingsLyricsSizeSection: View {
    @EnvironmentObject private var model: PlayerModel
    @State private var draft: Double?

    var body: some View {
        Section("歌词") {
            let size = draft ?? model.lyricsFontSize
            HStack {
                Text("字号")
                Slider(
                    value: Binding(
                        get: { draft ?? model.lyricsFontSize },
                        set: { draft = $0 }
                    ),
                    in: 12...36,
                    step: 1,
                    onEditingChanged: { editing in
                        guard !editing else { return }
                        let value = draft ?? model.lyricsFontSize
                        model.lyricsFontSize = value
                        model.applyLyricsFont()
                        draft = nil
                    }
                )
                Text("\(Int(size))")
                    .font(.caption.monospacedDigit())
                    .frame(width: 28, alignment: .trailing)
            }
            Text("播放页也可以用 A− / A+ 调整。时间偏移按曲目记住：+0.5 让歌词提前，−0.5 让歌词延后，长按微调 0.1 秒。")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }
}

struct SettingsView: View {
    @EnvironmentObject private var model: PlayerModel
    private let labels = ["32", "64", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"]

    var body: some View {
        Form {
            SettingsVolumeSection()
            SettingsLyricsSizeSection()
            Section("ReplayGain") {
                Toggle("按曲目增益播放", isOn: $model.replayGain)
                    .onChange(of: model.replayGain) { _, _ in model.applyReplayGain() }
            }
            Section("输出") {
                LabeledContent("当前设备", value: model.outputDeviceName)
                LabeledContent("接口", value: model.outputPortLabel)
                LabeledContent("实际输出", value: "\(model.playback.status.outputRate > 0 ? model.playback.status.outputRate : model.sessionRate) Hz")
                if model.playback.status.sourceRate > 0 {
                    LabeledContent("源采样率", value: "\(model.playback.status.sourceRate) Hz")
                }
                if model.usbAudioConnected {
                    LabeledContent("请求速率", value: "\(model.requestedRate) Hz")
                }
                Text("手机喇叭和蓝牙由系统决定采样率。下面的选项只在接上 USB-C 解码器或带耳放的转接头时生效。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Section("USB-C 转接头 / 耳放") {
                Toggle("跟随源采样率", isOn: $model.followRate)
                    .onChange(of: model.followRate) { _, _ in model.applyDacSettings() }
                Picker("最高采样率", selection: $model.dacMaxRate) {
                    ForEach(PlayerModel.standardRates, id: \.self) { rate in
                        Text(rateLabel(rate)).tag(rate)
                    }
                }
                .onChange(of: model.dacMaxRate) { _, _ in model.applyDacSettings() }
                if !model.followRate {
                    Picker("固定采样率", selection: $model.dacFixedRate) {
                        ForEach(PlayerModel.standardRates.filter { $0 <= model.dacMaxRate }, id: \.self) { rate in
                            Text(rateLabel(rate)).tag(rate)
                        }
                    }
                    .onChange(of: model.dacFixedRate) { _, _ in model.applyDacSettings() }
                }
                Text("最高可请求 384 kHz。跟随源采样率时，不超过上限和 384 kHz；超过上限的曲目会降到上限再播放。iOS 仍可能打开转接头实际支持的邻近速率，界面以实际输出为准。位深由 iOS 与解码器自动协商，应用不能单独选择 16/24/32-bit。这一版不能独占输出，也不能绕过系统混音。插上转接头后会重新打开输出。拔掉耳机或转接头时会暂停，避免声音改从手机喇叭播出。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Section("睡眠定时") {
                Button("15 分钟") { model.setSleep(minutes: 15) }
                Button("30 分钟") { model.setSleep(minutes: 30) }
                Button("45 分钟") { model.setSleep(minutes: 45) }
                Button("60 分钟") { model.setSleep(minutes: 60) }
                Button("本曲结束后暂停") { model.setSleepEndOfTrack() }
                Button("取消定时") { model.cancelSleep() }
                if let deadline = model.sleepDeadline {
                    Text("剩余 \(max(0, Int(deadline.timeIntervalSinceNow / 60))) 分钟")
                        .foregroundStyle(.secondary)
                } else if model.sleepEndOfTrack {
                    Text("本曲结束后暂停")
                        .foregroundStyle(.secondary)
                }
            }
            Section("收听配置") {
                TextField("配置名称", text: $model.profileName)
                Button("保存当前音量、均衡和 ReplayGain") { model.saveProfile() }
                ForEach(model.profiles) { profile in
                    HStack {
                        Button(profile.name) { model.applyProfile(profile) }
                        Spacer()
                        Button("删除", role: .destructive) { model.deleteProfile(profile) }
                    }
                }
                Text("配置记住音量、均衡和 ReplayGain，不包含曲目。最多 24 个。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Section("均衡") {
                Toggle("打开十段均衡", isOn: $model.eqOn)
                    .onChange(of: model.eqOn) { _, _ in model.applyEq() }
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack {
                        presetButton("平直", "flat")
                        presetButton("低音", "bass")
                        presetButton("摇滚", "rock")
                        presetButton("人声", "vocal")
                        presetButton("古典", "classical")
                        presetButton("爵士", "jazz")
                        presetButton("流行", "pop")
                    }
                }
                ForEach(0..<10, id: \.self) { index in
                    HStack {
                        Text(labels[index]).frame(width: 36, alignment: .leading)
                        Slider(value: $model.eqGains[index], in: -12...12) { _ in model.applyEq() }
                        Text(String(format: "%+.0f", model.eqGains[index]))
                            .font(.caption.monospacedDigit())
                            .frame(width: 32, alignment: .trailing)
                    }
                }
            }
        }
        .navigationTitle("设置")
    }

    private func rateLabel(_ rate: UInt32) -> String {
        if rate % 1000 == 0 {
            return "\(rate / 1000) kHz"
        }
        return String(format: "%.1f kHz", Double(rate) / 1000.0)
    }

    private func presetButton(_ title: String, _ key: String) -> some View {
        Button(title) { model.applyEqPreset(key) }
            .buttonStyle(.bordered)
    }
}

struct PlaylistShareButton: View {
    @EnvironmentObject private var model: PlayerModel
    let name: String
    let indexes: [Int]
    var title: String? = nil
    @State private var shareURL: URL?
    @State private var showShare = false

    var body: some View {
        Button {
            shareURL = model.exportPlaylistURL(name: name, indexes: indexes)
            showShare = shareURL != nil
        } label: {
            if let title {
                Text(title)
            } else {
                Image(systemName: "square.and.arrow.up")
            }
        }
        .disabled(indexes.isEmpty)
        .sheet(isPresented: $showShare) {
            if let shareURL {
                ActivityShareView(url: shareURL)
            }
        }
    }
}

struct ActivityShareView: UIViewControllerRepresentable {
    let url: URL

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

struct PlaylistListView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        List {
            if model.playlists.isEmpty {
                Text("还没有播放列表。可以打开 M3U，或在曲目列表里保存当前列表。")
                    .foregroundStyle(.secondary)
            }
            ForEach(model.playlists) { playlist in
                NavigationLink {
                    TrackListView(title: playlist.name, indexes: model.playlistIndexes(playlist))
                } label: {
                    HStack {
                        Text(playlist.name)
                        Spacer()
                        Text("\(playlist.trackIds.count)")
                            .foregroundStyle(.secondary)
                            .font(.caption.monospacedDigit())
                    }
                }
                .contextMenu {
                    PlaylistShareButton(name: playlist.name, indexes: model.playlistIndexes(playlist), title: "导出播放列表文件")
                }
            }
            .onDelete { offsets in
                for index in offsets {
                    model.deletePlaylist(model.playlists[index])
                }
            }
        }
        .navigationTitle("播放列表")
    }
}

struct AlbumMetaView: View {
    @EnvironmentObject private var model: PlayerModel
    @Environment(\.dismiss) private var dismiss
    let artist: String
    let album: String
    @State private var queryArtist = ""
    @State private var queryAlbum = ""
    @State private var hits: [AlbumHit] = []
    @State private var selected: AlbumHit?
    @State private var remoteTracks: [AlbumTrackMeta] = []
    @State private var busy = false
    @State private var message = ""

    var body: some View {
        NavigationStack {
            Form {
                TextField("艺人", text: $queryArtist)
                TextField("专辑", text: $queryAlbum)
                Button(busy ? "正在检索…" : "检索") {
                    Task { await search() }
                }
                .disabled(busy)
                if !message.isEmpty {
                    Text(message).foregroundStyle(.secondary)
                }
                ForEach(hits) { hit in
                    Button {
                        Task { await pick(hit) }
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(hit.album).foregroundStyle(.primary)
                            Text([hit.artist, hit.year, hit.source].filter { !$0.isEmpty }.joined(separator: " · "))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                if let selected {
                    Text("已选 \(selected.album)，曲目 \(remoteTracks.count) 首")
                    Button("保存到播放列表") {
                        model.applyAlbumMetadata(artist: artist, album: album, hit: selected, remoteTracks: remoteTracks)
                        dismiss()
                    }
                    .disabled(remoteTracks.isEmpty)
                }
                Text("会更新曲库里显示的标题、艺人和专辑。音频文件和 NAS 上的标签不会改。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .navigationTitle("专辑元数据")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("关闭") { dismiss() }
                }
            }
            .onAppear {
                queryArtist = artist
                queryAlbum = album
            }
        }
    }

    private func search() async {
        busy = true
        message = "正在检索专辑…"
        hits = await AlbumLookup.search(artist: queryArtist, album: queryAlbum)
        message = hits.isEmpty ? "没有找到专辑" : "找到 \(hits.count) 张专辑"
        busy = false
    }

    private func pick(_ hit: AlbumHit) async {
        busy = true
        selected = hit
        remoteTracks = await AlbumLookup.tracks(for: hit)
        message = remoteTracks.isEmpty ? "正在读取曲目…" : "已读取曲目，可以保存"
        if remoteTracks.isEmpty {
            message = "没有读到曲目"
        }
        busy = false
    }
}
