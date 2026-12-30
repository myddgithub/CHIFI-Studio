import SwiftUI
import UIKit

struct ContentView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        TabView {
            NavigationStack { ConnectView() }
                .tabItem { Label("连接", systemImage: "externaldrive.connected.to.line.below") }
            NavigationStack { LibraryView() }
                .tabItem { Label("曲库", systemImage: "music.note.list") }
            NavigationStack { NowPlayingView() }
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
                Button(model.busy ? "正在连接…" : "连接") {
                    hideKeyboard()
                    model.connect()
                }
                .disabled(model.host.isEmpty || model.share.isEmpty || model.busy || model.trackLoading)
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
                        } else {
                            Text(item.name).foregroundStyle(.secondary)
                        }
                    }
                    Button("扫描当前文件夹") {
                        hideKeyboard()
                        model.scanCurrentFolder()
                    }
                        .disabled(model.busy || model.trackLoading)
                }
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
    UIApplication.shared.sendAction(
        #selector(UIResponder.resignFirstResponder),
        to: nil,
        from: nil,
        for: nil
    )
}

struct LibraryView: View {
    @EnvironmentObject private var model: PlayerModel

    var body: some View {
        List {
            if model.tracks.isEmpty {
                Text("先连接 NAS，再扫描一个文件夹。")
                    .foregroundStyle(.secondary)
            }
            ForEach(Array(model.tracks.enumerated()), id: \.element.id) { index, track in
                Button {
                    model.play(index)
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(track.title).foregroundStyle(.primary)
                        Text([track.artist, track.album].filter { !$0.isEmpty }.joined(separator: " · "))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .navigationTitle("曲库")
    }
}

struct NowPlayingView: View {
    @EnvironmentObject private var model: PlayerModel
    @State private var dragging = false
    @State private var scrub: Double = 0

    var body: some View {
        VStack(spacing: 16) {
            Text(model.status.title.isEmpty ? "还没有在播放" : model.status.title)
                .font(.title2)
                .multilineTextAlignment(.center)
            Text([model.status.artist, model.status.album].filter { !$0.isEmpty }.joined(separator: " · "))
                .foregroundStyle(.secondary)
            if model.status.outputRate > 0 {
                Text("源 \(model.status.sourceRate) Hz · 输出 \(model.status.outputRate) Hz")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Text("\(model.outputPortLabel) · \(model.outputDeviceName)")
                .font(.caption)
                .foregroundStyle(.secondary)
            Slider(
                value: Binding(
                    get: { dragging ? scrub : model.status.positionSecs },
                    set: { scrub = $0 }
                ),
                in: 0...max(model.status.durationSecs, 0.1),
                onEditingChanged: { editing in
                    dragging = editing
                    if !editing { model.seek(scrub) }
                }
            )
            HStack {
                Text(clock(dragging ? scrub : model.status.positionSecs))
                Spacer()
                Text(clock(model.status.durationSecs))
            }
            .font(.caption.monospacedDigit())
            HStack(spacing: 28) {
                Button { model.previous() } label: { Image(systemName: "backward.fill") }
                Button { model.togglePlay() } label: {
                    Image(systemName: model.status.playing ? "pause.fill" : "play.fill")
                        .font(.largeTitle)
                }
                Button { model.next() } label: { Image(systemName: "forward.fill") }
            }
            .font(.title2)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 8) {
                    if model.lyrics.isEmpty {
                        Text(model.status.lyric.isEmpty ? "没有歌词" : model.status.lyric)
                            .foregroundStyle(.secondary)
                    }
                    ForEach(Array(model.lyrics.enumerated()), id: \.element.id) { index, line in
                        lyricLine(line, active: index == activeLyricIndex)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if !model.errorText.isEmpty {
                Text(model.errorText).font(.caption).foregroundStyle(.red)
            }
        }
        .padding()
        .navigationTitle("正在播放")
    }

    private var playbackPosition: Double {
        dragging ? scrub : model.status.positionSecs
    }

    private var activeLyricIndex: Int? {
        var best: Int?
        for (index, line) in model.lyrics.enumerated() where line.time <= playbackPosition + 0.05 {
            best = index
        }
        return best
    }

    @ViewBuilder
    private func lyricLine(_ line: LyricLine, active: Bool) -> some View {
        if active && !line.words.isEmpty {
            Text(highlightedWords(line))
        } else {
            Text(line.text)
                .foregroundStyle(active ? Color.primary : Color.secondary)
                .fontWeight(active ? .semibold : .regular)
        }
    }

    private func highlightedWords(_ line: LyricLine) -> AttributedString {
        var output = AttributedString()
        let current = activeWordIndex(line)
        for (index, word) in line.words.enumerated() {
            var piece = AttributedString(word.text)
            if current == index {
                piece.foregroundColor = Color.accentColor
                piece.font = .body.weight(.bold)
            } else if word.time <= playbackPosition + 0.02 {
                piece.foregroundColor = Color.primary
                piece.font = .body.weight(.semibold)
            } else {
                piece.foregroundColor = Color.secondary
                piece.font = .body
            }
            output += piece
        }
        return output
    }

    private func activeWordIndex(_ line: LyricLine) -> Int? {
        guard !line.words.isEmpty else { return nil }
        var best = 0
        for (index, word) in line.words.enumerated() {
            if word.time <= playbackPosition + 0.02 {
                best = index
            } else {
                break
            }
        }
        return best
    }

    private func clock(_ secs: Double) -> String {
        let total = max(0, Int(secs.rounded()))
        return String(format: "%d:%02d", total / 60, total % 60)
    }
}

struct SettingsView: View {
    @EnvironmentObject private var model: PlayerModel
    private let labels = ["32", "64", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"]

    var body: some View {
        Form {
            Section("音量") {
                Slider(value: $model.volume, in: 0...1) { _ in model.applyVolume() }
            }
            Section("ReplayGain") {
                Toggle("按曲目增益播放", isOn: $model.replayGain)
                    .onChange(of: model.replayGain) { _, _ in model.applyReplayGain() }
            }
            Section("输出") {
                LabeledContent("当前设备", value: model.outputDeviceName)
                LabeledContent("接口", value: model.outputPortLabel)
                LabeledContent("实际输出", value: "\(model.status.outputRate > 0 ? model.status.outputRate : model.sessionRate) Hz")
                if model.status.sourceRate > 0 {
                    LabeledContent("源采样率", value: "\(model.status.sourceRate) Hz")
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
                Text("最高可请求 192 kHz。跟随源采样率时，不超过上限和 192 kHz；超过上限的曲目会降到上限再播放。iOS 仍可能打开转接头实际支持的邻近速率，界面以实际输出为准。这一版不能独占输出，也不能绕过系统混音。插上转接头后会重新打开输出。拔掉耳机或转接头时会暂停，避免声音改从手机喇叭播出。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Section("均衡") {
                Toggle("打开十段均衡", isOn: $model.eqOn)
                    .onChange(of: model.eqOn) { _, _ in model.applyEq() }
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
}
