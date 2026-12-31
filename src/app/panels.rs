//! The side panels and their dialogs: help, cue playlist, DSP, online switches, cache, lyrics, staff window.

use eframe::egui;

use super::*;

impl HiFiApp {
    /// Help lives in the right panel as its own tab: no floating window to close.
    pub(super) fn draw_help_panel(&mut self, ui: &mut egui::Ui) {
        let en = self.lang == Lang::En;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let sections: &[(&str, &[&str])] = if en {
                &[
                    (
                        "Play and transport",
                        &[
                            "Click a track to select it. Double-click to play.",
                            "Space: play or pause. S: stop. N / P: next or previous track.",
                            "← / →: seek. Hold Shift for a larger step. J / L: fine seek.",
                            "↑ / ↓ or = / -: volume.",
                            "⏮ / ⏭: previous or next track. ⏹: stop.",
                            "⏪ / ⏩: back or forward 10 seconds. Right-click those buttons to turn to the previous or next page.",
                            "Page plays the time range on screen, then stops. Click again to play it again.",
                            "After a range is selected, Page becomes Sel and plays only that range.",
                            "Fit shows only the selected time range.",
                            "Slow / Fast change tempo without changing pitch. Right-click either button to return to 1.00×.",
                            "Closing the window hides CHIFI Studio in the tray and playback continues. Quit in the tray menu exits.",
                        ],
                    ),
                    (
                        "Time plot, selection and zoom",
                        &[
                            "The waveform, spectrogram, pitch and staff share one time window. The default span is 4 seconds.",
                            "Click the plot to seek.",
                            "Drag to select a time range. Right-click the waveform, spectrogram or pitch plot to clear the selection.",
                            "The wheel zooms around the mouse position. The span can go from 0.5 seconds up to 32 seconds.",
                            "When zoom-out is already at the limit, keep scrolling to bring earlier or later audio in from the side under the mouse.",
                            "Fit, the staff time row, and the staff right-click menu can show only the selection.",
                        ],
                    ),
                    (
                        "Library and folders",
                        &[
                            "Import a folder, or drop files and folders on the window.",
                            "Click selects a track. Double-click plays it. Ctrl or Shift selects more than one track. Ctrl+A selects every track in the list.",
                            "While the pointer is over the library folders: Up and Down move the selection, Right expands a folder or enters the first child, Left collapses the folder or moves to the parent.",
                            "Search, Favorites, and right-click Remove from library are available. Removing a track does not delete the file. Refresh this folder rescans that folder and updates the playlist info of its tracks with the current rules. Ratings stay.",
                            "If the filename has no artist, import uses the track folder and its parent folder.",
                            "Import drops a leading track number such as 01、, 01., 01 -, or (01). Titles already saved in the library are cleaned the same way.",
                            "Right-click a track to search Google for title + artist, or to search the album.",
                            "Right-click a library folder to search Google from the folder name, or to look up album metadata and save it to the files and the playlist.",
                            "Right-click one or more playlist tracks to edit or batch-edit the title and artist. Show in library folder opens that track's folder in the library tree.",
                            "Open or save M3U / M3U8 from the top bar, or drop a playlist on the window. Saved lists use UTF-8; old ANSI M3U files can still be read.",
                            "Open or drop a CUE to list its tracks. A single-image album can pick up a neighbouring CUE automatically.",
                            "CUE tracks can be queued or played next. The whole album can be added to or removed from Favorites.",
                        ],
                    ),
                    (
                        "Convert audio",
                        &[
                            "Right-click one or more tracks and choose Convert audio.",
                            "Right-click a library folder to convert every audio file in that folder and its subfolders.",
                            "Choose FLAC, WAV, MP3, M4A or OGG, plus sample rate, channels, and bit depth or bitrate.",
                            "Keep original leaves the source sample rate or channel count unchanged.",
                            "Output files are named from the playlist artist and title. A number is added if that name already exists.",
                            "CUE tracks are cut to their own range. SACD tracks are decoded by the player, then converted.",
                            "Conversion needs ffmpeg. Install ffmpeg, or set the FFMPEG environment variable.",
                        ],
                    ),
                    (
                        "Queue and sleep",
                        &[
                            "Right-click a track to add it to the queue or play it next.",
                            "The Queue tab lasts for this session only.",
                            "Sleep can pause after 15, 30, 45, 60 or 90 minutes, or after the current track.",
                        ],
                    ),
                    (
                        "Output and formats",
                        &[
                            "The output device in Settings is remembered. An empty choice follows the system default.",
                            "Bluetooth speakers always use shared mode.",
                            "Prefer WASAPI Exclusive tries the file sample rate, then falls back to shared mode if the device refuses.",
                            "DoP sends stereo DSD as marked PCM over exclusive WASAPI. An SDK build can also use native ASIO 1-bit.",
                            "DoP and ASIO bypass the player EQ and software volume. Use the DAC or amplifier volume.",
                            "Direct bit-perfect output needs exclusive non-DSD playback and skips EQ, volume and the limiter.",
                            "If neither DSD path is available, DSD is decoded to PCM. Multichannel audio is downmixed to stereo.",
                            "Played directly: MP3, FLAC, WAV, OGG/Opus, M4A/AAC, AIFF, DSF, DFF and SACD ISO.",
                            "WMA, WavPack, APE, TTA, Musepack and similar files are converted once to a cached WAV with ffmpeg.",
                        ],
                    ),
                    (
                        "USB-C DAC sample rates (macOS)",
                        &[
                            "Choose the USB-C DAC or headphone amp in Settings → Output. macOS follows the file sample rate, capped by Maximum output sample rate (up to 384 kHz).",
                            "Support for 384 kHz does not mean every rate up to 384 kHz is available. Some dongles list 44.1/48/96/192/384 kHz but do not list 88.2, 176.4 or 352.8 kHz.",
                            "Playback uses a rate the device lists. If the file rate is unavailable, it falls back to the highest listed rate at or below the file rate. For example, a 352.8 kHz file on a dongle that lists 192 and 384 kHz plays at 192 kHz.",
                            "DSD is converted to 88.2 kHz PCM. If the device does not list 88.2 kHz, the highest listed rate within the cap is used.",
                            "Maximum output sample rate is a ceiling, not a request to upsample ordinary PCM. Direct bit-perfect output also requires the exclusive stream to open at the file's own rate.",
                            "The Settings line shows the rate that actually opened. Bit depth is negotiated by Core Audio and the DAC; there is no separate 16/24/32-bit switch.",
                        ],
                    ),
                    (
                        "Waveform, spectrogram and spectrum",
                        &[
                            "With lyrics off, the centre panel shows Spectrogram, Pitch or Staff.",
                            "Spectrogram and Pitch share the time window with the waveform.",
                            "Staff mode drops the waveform row and gives that height to the staff.",
                            "The spectrogram and spectrum default to the file Nyquist: 48 kHz for 96 kHz audio, 96 kHz for 192 kHz audio.",
                            "Frequency range under Spectrogram can stay on Auto, or use 20 / 24 / 48 / 96 kHz. A manual ceiling crops both plots and never goes past the file Nyquist.",
                            "Direct DSD hides these graphs and gives the space to lyrics.",
                            "For 1-bit DSD, the waveform is drawn from stream density and cached per file.",
                        ],
                    ),
                    (
                        "Staff pitch band",
                        &[
                            "Staff draws the vocal fundamental as absolute pitch against time. It is a pitch band, not a rhythmic score.",
                            "It is intended for one voice or a solo instrument. The Vocals source in Shiyun is the cleanest input.",
                            "Pitch is quantized to the nearest semitone. A new note must hold for 3 frames before the band switches.",
                            "When a key is known, the key signature is written after the clef. Only notes outside that key get an accidental.",
                            "Note names shows the full name of each confirmed note. Solfège uses numbered 1–7 and shows 1=X or 6=X.",
                            "If the estimated key is wrong, choose a tonic in Key and tick Minor. Auto returns to the estimate. A manual key is saved per track.",
                            "Vibrato runs from 0 to 13. 0 is off, and 13 is the previous strongest setting. Each step changes the smoothing window by one frame.",
                            "Above and Below choose 0 to 5 ledger lines separately.",
                            "Right-click the staff to open it in a separate window. The height stays the same, the width starts at 75% of the screen, and the window can be resized.",
                            "After selecting a range on the staff, right-click to delete the pitch curve in that range, show only the selection, or clear the selection.",
                            "After an alignment is loaded, each character or English word is drawn under the staff at its aligned time. An English word is also split into phonemes, and each phoneme is drawn at its own aligned time. A syllable held across several notes gets a continuation line. Chinese lyrics can also show pinyin with tone numbers, such as xiao3.",
                            "Alignment skips an ID tag, the song title, and credit lines before the lyrics, including bilingual credits such as lyricist and composer. Those lines are left off the staff so they do not cover the sung words or take their time. A syllable squeezed almost to nothing is moved apart from the next character so the two glyphs do not overlap on the staff.",
                        ],
                    ),
                    (
                        "Save and export a score",
                        &[
                            "Save score analyzes the whole track and writes pitch, notes and key beside the audio. When a vocal stem exists, it analyzes pure vocals.wav.",
                            "The next open loads that score. Click a note to move it down a semitone, up a semitone, or restore the detected pitch.",
                            "Import alignment reads a Praat TextGrid or align.json. Empty intervals and SP/AP are skipped.",
                            "Align lyrics force-aligns the current lyrics to pure vocals and writes align.json plus a TextGrid. Chinese lyrics use the Mandarin model. English lyrics use the English model. A song with both languages aligns each line with the matching model. Separate vocals first. If SOFA or a needed model is missing, Install / repair SOFA downloads the code, the Mandarin model, and the English model. It reuses the separation environment, and keeps an existing CUDA PyTorch.",
                            "Export study data writes CSV, JSON and TextGrid beside the audio, one row per character or English word. It needs a saved score and an alignment. Open the CSV in Excel. MIDI pitch 69 is A4. English words also include each phoneme time.",
                            "Export staff writes a white page with black ink beside the audio and opens it in the browser.",
                            "Each exported row is 5 to 20 seconds. Row height, note size, time-scale size and lyric size can be adjusted separately. Lyric size defaults to 11.",
                            "The exported page can hide note names, hide solfège, or hide both.",
                        ],
                    ),
                    (
                        "Pitch extraction",
                        &[
                            "Shiyun → Pitch extraction sets the analysis window, voicing threshold, smoothing and octave checks.",
                            "Male, Female, Child, Bel canto, Opera and Wide range presets set the search range and the staff display range together.",
                            "Wide range uses 50–4000 Hz, including very high whistle notes.",
                            "The playhead readout shows Hz, the nearest note and cents.",
                        ],
                    ),
                    (
                        "Shiyun vocal separation",
                        &[
                            "In Shiyun, Separate this track runs Demucs in the background.",
                            "If no local environment exists, Install / repair creates a venv in the app data folder and installs Demucs and PyTorch.",
                            "Models: htdemucs, htdemucs_ft, htdemucs_6s, mdx_extra, mdx_extra_q.",
                            "When separation finishes, switch Mix / Vocals / Instrumental at the same playback position.",
                            "Transpose raises or lowers pitch by semitones and keeps the tempo. Use it on the separated instrumental when you want the backing track in another key. Range is −12 to +12. Reset returns to the original pitch. DSD passthrough does not apply this shift.",
                            "Save instrumental as writes the shifted backing track as a WAV. The file keeps the original tempo.",
                            "Long CUE or SACD files separate only the current track. DSD is converted to 44.1 kHz PCM first.",
                            "Vocals with original highs mixes the original sound above the crossover back into the vocal stem. Remix applies a new cutoff or amount without running Demucs again.",
                            "Export vocals copies the result as “name - vocals.wav”.",
                        ],
                    ),
                    (
                        "Lyrics",
                        &[
                            "Timed lyrics highlight line by line. Enhanced LRC with word times highlights the current word.",
                            "Automatic search checks local LRC, LRCLIB, NetEase, QQ Music, Kugou, Kuwo and lyrics.ovh.",
                            "Right-click the lyrics to choose a source. A successful search is saved beside the audio as LRC.",
                            "Search lyrics lets you type a title and artist and choose a source, even after lyrics are already loaded.",
                            "If no lyrics are found, the lyric area shows the current output sample rate.",
                            "±0.5 s shifts the timing; right-click those buttons for ±0.1 s. A− / A+ sets the font size from 12 to 36.",
                        ],
                    ),
                    (
                        "Network, profiles and data",
                        &[
                            "Network / UPnP scans for UPnP renderers and Chromecast, and can browse UPnP media servers.",
                            "Local PCM tracks can be cast. DSD and SACD stay on this machine. If a device asks for authentication, playback stays local.",
                            "Settings can save up to 24 listening profiles: volume, EQ, output device, exclusive mode and DSD mode.",
                            "Themes are in Settings. The Chinese / English switch is next to Help.",
                            "Windows data stays in %APPDATA%\\HiFiPlayer. macOS data stays in ~/Library/Application Support/HiFiPlayer.",
                            "Import library under Settings → Library merges an old library.json, backup or recovery file without rescanning.",
                        ],
                    ),
                ]
            } else {
                &[
                    (
                        "播放与走带",
                        &[
                            "单击曲目只选中，双击才播放。",
                            "空格：播放或暂停。S：停止。N / P：下一首或上一首。",
                            "← / →：快退或快进。按住 Shift 加大步长。J / L：微调。",
                            "↑ / ↓ 或 = / -：音量。",
                            "⏮ / ⏭：上一首或下一首。⏹：停止。",
                            "⏪ / ⏩：后退或前进 10 秒。右键这两个按钮翻到上一页或下一页。",
                            "「此页」播放界面上的这一段时间，播完停止。再点一次会再播放。",
                            "拖出选区后，「此页」变为「选」，只播放选中部分。",
                            "「选区」只显示选中的时间区域。",
                            "「慢 / 快」变速不变调。右键这两个按钮回到 1.00×。",
                            "关闭窗口会把 CHIFI Studio 收进托盘并继续播放。托盘菜单里的「退出」才结束程序。",
                        ],
                    ),
                    (
                        "时间图、选区与缩放",
                        &[
                            "波形、声谱、音高和五线谱共用同一段时间窗口。默认显示 4 秒。",
                            "单击时间图跳转到该位置。",
                            "拖动可选中一段时间。在波形、声谱或音高图上右键可清除选区。",
                            "滚轮以鼠标所在位置为中心缩放。显示范围从 0.5 秒到 32 秒。",
                            "缩小已经到极限时，继续滚动会让更早或更晚的声音从鼠标所在的一侧进入显示区。",
                            "「选区」、五线谱时间行，以及五线谱右键菜单，都可以只显示选中区域。",
                        ],
                    ),
                    (
                        "资料库与文件夹",
                        &[
                            "导入文件夹，或把文件和文件夹拖进窗口。",
                            "单击选中曲目，双击播放。Ctrl 或 Shift 可多选。Ctrl+A 全选当前列表里的曲目。",
                            "指针在资料库文件夹上时：上下键移动选中，右键打开折叠或进入第一个子文件夹，左键收起；已经收起时回到上一级。",
                            "可以搜索、加入最爱。右键「从曲库移除」不会删除文件。右键「刷新此文件夹」会重扫这个文件夹，并按当前规则更新其中曲目的播放列表信息。星级保留。",
                            "导入时若文件名没有艺人，会参考所在文件夹和上一级文件夹。",
                            "导入时去掉文件名开头的曲序号，例如 01、、01.、01 - 和（01）。已保存在曲库里的标题也会去掉这类序号。",
                            "右键曲目可用「标题+艺人」做 Google 检索，也可检索专辑。",
                            "右键资料库文件夹可按文件夹信息做 Google 检索，也可检索专辑元数据并保存到本地和播放列表。",
                            "播放列表可单选或多选后右键，修改或批量修改标题和艺人。右键「定位到曲库文件夹」会在资料库里打开这首曲目所在的文件夹。",
                            "顶栏可打开或保存 M3U / M3U8，也可把列表拖进窗口。保存使用 UTF-8，旧的 ANSI M3U 仍可读取。",
                            "打开或拖入 CUE 会列出分轨。没有自动分轨的单镜像专辑会读取同目录的 CUE。",
                            "CUE 分轨可加入队列或下一首播放。整张专辑可加入或取消最爱。",
                        ],
                    ),
                    (
                        "转换音频",
                        &[
                            "右键一首或多首曲目，选择「转换音频」。",
                            "在资料库里右键文件夹，可转换该文件夹及子文件夹中的全部音频。",
                            "可选 FLAC、WAV、MP3、M4A、OGG，以及采样率、声道、位深或码率。",
                            "「保持原样」表示不改源文件的采样率或声道数。",
                            "输出文件名使用播放列表里的艺人和标题。重名时自动加上序号。",
                            "CUE 分轨按各自起止时间切开。SACD 分轨先由本程序解码，再转换。",
                            "转换需要 ffmpeg。请安装 ffmpeg，或设置环境变量 FFMPEG。",
                        ],
                    ),
                    (
                        "队列与睡眠",
                        &[
                            "右键曲目可「加入队列」或「下一首播放」。",
                            "「队列」页只在本次运行有效。",
                            "睡眠定时可在 15、30、45、60、90 分钟后暂停，或在本曲结束后暂停。",
                        ],
                    ),
                    (
                        "输出与格式",
                        &[
                            "设置里的输出设备会被记住。留空时跟随系统默认设备。",
                            "蓝牙音箱只用共享模式。",
                            "「优先 WASAPI 独占」先按文件采样率打开，设备不接受时退回共享模式。",
                            "DoP 把立体声 DSD 封装成带标记的 PCM，经 WASAPI 独占送出。用 SDK 编译的版本还可走 ASIO 原生 1-bit。",
                            "DoP 和 ASIO 会旁路本程序的均衡和软件音量，请用解码器或功放调节音量。",
                            "直出要求独占且不是 DSD，并跳过均衡、音量和限幅。",
                            "两条 DSD 路径都不可用时，DSD 会解码成 PCM。多声道会下混成立体声。",
                            "可直接播放：MP3、FLAC、WAV、OGG/Opus、M4A/AAC、AIFF、DSF、DFF 和 SACD ISO。",
                            "WMA、WavPack、APE、TTA、Musepack 等格式会用 ffmpeg 转成缓存 WAV，只转一次。",
                        ],
                    ),
                    (
                        "USB-C 解码器采样率（macOS）",
                        &[
                            "在设置 → 输出里选择 USB-C 解码器或耳放。macOS 默认跟随文件采样率，并由「最高输出采样率」限制上限（最高 384 kHz）。",
                            "支持 384 kHz 不代表支持 384 kHz 以下的每一档。有些转接头只列出 44.1/48/96/192/384 kHz，却没有 88.2、176.4 或 352.8 kHz。",
                            "播放只使用设备实际列出的速率。文件速率不可用时，退回不超过文件速率的最高已列出速率。例如只列出 192 和 384 kHz 的转接头播放 352.8 kHz 文件时，会以 192 kHz 播放。",
                            "DSD 会先转成 88.2 kHz PCM；设备没有 88.2 kHz 时，使用上限内设备列出的最高速率。",
                            "「最高输出采样率」是上限，不是强制上采样；普通 PCM 不会因此从 352.8 kHz 升到 384 kHz。直出还要求独占流按文件自身的速率打开。",
                            "设置栏显示实际打开的速率。位深由 Core Audio 和解码器协商，没有单独的 16/24/32-bit 开关。",
                        ],
                    ),
                    (
                        "波形、声谱与频谱",
                        &[
                            "关闭歌词时，中间显示声谱、音高或五线谱。",
                            "声谱和音高与波形共用同一段时间窗口。",
                            "五线谱模式会去掉波形行，把高度让给谱表。",
                            "声谱和频谱默认显示到文件的奈奎斯特频率：96 kHz 曲目到 48 kHz，192 kHz 曲目到 96 kHz。",
                            "「声谱」下的频率范围可选自动，或 20 / 24 / 48 / 96 kHz。手动上限同时裁切两张图，且不会超过文件本身的奈奎斯特频率。",
                            "直推 DSD 时收起这些图，把空间留给歌词。",
                            "1-bit DSD 的波形由码流密度画出，并按文件缓存。",
                        ],
                    ),
                    (
                        "五线谱音高带",
                        &[
                            "五线谱把人声基频按绝对音高随时间画出来。它是音高带，不是带节奏的乐谱。",
                            "适合单声部人声或独奏。在拾韵里切到人声轨，结果最干净。",
                            "音高量化到最近的半音。新音高要连续保持 3 帧才切换。",
                            "有调性时，调号写在谱号后面。只有调外的音才标升降号。",
                            "「音名」显示每个确定音的完整音名。「唱名」改用数字 1–7，并显示 1=X 或 6=X。",
                            "估计调性不对时，在「调性」里指定主音并勾选「小调」。选「自动」恢复估计。手动调性按曲目保存。",
                            "「颤音」从 0 调到 13。0 为关，13 为原来的最强档。每一档把平滑窗口加减 1 帧。",
                            "「上加线」「下加线」可分别选择 0 到 5 条。",
                            "右键五线谱可单独窗口显示。高度保持不变，宽度先到屏幕的 75%，之后可以调整宽高。",
                            "在五线谱上拖出选区后，右键可删除该区域的音高曲线、只显示选中区域，或清除选区。",
                            "读入对齐后，五线谱下方按时间显示每个字或英语单词。英语单词会再拆成音素，每个音素按自己的对齐时间显示。一字多音时后面画延音线。中文还可再显示拼音和声调，例如 xiao3。",
                            "对齐会跳过歌词开头的编号、歌名，以及词、曲、制作人等署名，包括「词Lyrics by」这类中英对照署名。这些内容不画在五线谱上，避免叠在唱词上或占掉唱词的时间。被压成极短的字会和下一个字拉开，避免谱面上两个字叠在一起。",
                        ],
                    ),
                    (
                        "保存与导出曲谱",
                        &[
                            "「保存曲谱」分析整首，把音高、音符和调性写到音频旁边。有分离人声时，按纯人声 vocals.wav 分析。",
                            "下次打开会读回这份曲谱。点某个音，可降半音、升半音或恢复原音。",
                            "「导入对齐」读取 Praat TextGrid 或 align.json。空区间和 SP/AP 会跳过。",
                            "「SOFA 对齐歌词」用纯人声和当前歌词做强制对齐，生成 align.json 和 TextGrid。中文歌词用普通话模型，英语歌词用英语模型。同一首歌里两种语言都有时，各行用对应的模型。需要先分离人声。尚未安装或缺少模型时，「安装 / 修复 SOFA」会下载 SOFA、普通话模型和英语模型，并复用已有的分离环境；已有 CUDA 版 PyTorch 时直接用 GPU。",
                            "「导出研究数据」按字或英语词写出 CSV、JSON 和 TextGrid，写到音频旁边。需要已保存的曲谱和对齐。CSV 可用 Excel 打开。MIDI 音高里 69 是 A4。英语词还带每个音素的时间。",
                            "「导出五线谱」在音频旁边写出白底黑字的页面，并用浏览器打开。",
                            "导出的每一行是 5 到 20 秒。行高、音名字号、时间刻度字号和歌词字号都可以分开调。歌词字号默认 11。",
                            "导出页可以不显示音名、不显示唱名，或两个都不显示。",
                        ],
                    ),
                    (
                        "音高提取",
                        &[
                            "「拾韵 → 音高提取」可调分析窗、浊音置信度、平滑和八度纠正。",
                            "男声、女声、童声、美声、戏曲、宽域预设会同时设好搜索范围和五线谱显示范围。",
                            "宽域为 50–4000 Hz，包含很高的海豚音。",
                            "播放头读数显示 Hz、最近音名和音分。",
                        ],
                    ),
                    (
                        "拾韵 · 人声分离",
                        &[
                            "在「拾韵」页点「分离当前曲目」，Demucs 在后台运行。",
                            "没有本地环境时，「安装 / 修复分离环境」会在应用数据目录建立 venv，并安装 Demucs 和 PyTorch。",
                            "模型：htdemucs、htdemucs_ft、htdemucs_6s、mdx_extra、mdx_extra_q。",
                            "分离完成后，可在同一播放位置切换原曲、人声、伴奏。",
                            "「变调」按半音升降音高，速度不变。分离出伴奏后，可用它把伴奏改到别的调。范围是 −12 到 +12。「归零」回到原调。DSD 直出时不做变调。",
                            "「伴奏另存为」把当前变调后的伴奏保存为 WAV，速度与原伴奏相同。",
                            "CUE 或 SACD 长文件只分离当前曲目。DSD 会先转成 44.1 kHz PCM。",
                            "「人声含原曲高频」把分频点以上的原曲叠回人声。改分频点或混合量后点「重新混合」，不用重跑 Demucs。",
                            "「导出人声」复制为「曲名 - vocals.wav」。",
                        ],
                    ),
                    (
                        "歌词",
                        &[
                            "带时间的歌词逐行高亮。带逐词时间的增强 LRC 会高亮当前词。",
                            "自动模式会查本地 LRC、LRCLIB、网易云、QQ 音乐、酷狗、酷我和 lyrics.ovh。",
                            "右键歌词可指定来源。查找成功后会在音频旁边保存为 LRC。",
                            "「自主搜词」可填写标题和艺人，并选择来源。已有本地或在线歌词时也可以再查。",
                            "找不到歌词时，歌词区显示当前输出采样率。",
                            "±0.5 秒调整时间轴，右键这两个按钮则是 ±0.1 秒。A− / A+ 把字号调到 12–36。",
                        ],
                    ),
                    (
                        "网络、配置与数据",
                        &[
                            "「网络 / UPnP」扫描 UPnP 渲染器和 Chromecast，也可浏览 UPnP 媒体服务器。",
                            "本机普通音频可以推送。DSD 和 SACD 留在本机播放。对方要求认证时，改在本机播放。",
                            "设置里最多可保存 24 个收听配置：音量、均衡、输出设备、独占和 DSD 方式。",
                            "主题在设置里。中英文切换在「帮助」旁边。",
                            "Windows 数据仍在 %APPDATA%\\HiFiPlayer。macOS 数据仍在 ~/Library/Application Support/HiFiPlayer。",
                            "「设置 → 资料库」里的「导入曲库」可合并旧的 library.json、备份或恢复文件，不必重新扫描。",
                        ],
                    ),
                ]
            };
            for (title, items) in sections {
                ui.label(
                    egui::RichText::new(*title)
                        .color(theme::TEXT_BRIGHT())
                        .strong()
                        .size(theme::palette().heading_pt),
                );
                ui.add_space(2.0);
                for item in *items {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("·")
                                .color(theme::ACCENT())
                                .size(theme::palette().body_pt),
                        );
                        ui.label(
                            egui::RichText::new(*item)
                                .color(theme::TEXT_DIM())
                                .size(theme::palette().body_pt - 1.0),
                        );
                    });
                }
                ui.add_space(10.0);
            }
        });
    }
    pub(super) fn paint_cue_playlist(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let Some(sheet) = self.cue.clone() else {
            self.lib_filter = LibFilter::All;
            return;
        };
        let playlist_font = self
            .typography
            .font(crate::typography::TextArea::Playlist)
            .to_string();
        let playlist_family = crate::fonts::ready_family(ui.ctx(), &playlist_font);
        let playlist_spacing = self
            .typography
            .spacing(crate::typography::TextArea::Playlist);
        crate::fonts::scope_area_font(ui, &playlist_font);
        ui.label(
            egui::RichText::new(tr.tf2("cue_header", &sheet.name, sheet.tracks.len()))
                .color(theme::TEXT())
                .small(),
        );
        // Same row shape as the normal playlist:
        // # | title | artist | favorites | duration.
        let num_w = 32.0_f32;
        let star_w = 92.0_f32;
        let dur_w = 48.0_f32;
        let gap = 6.0_f32;
        let header_h = 18.0_f32;
        let row_h = (26.0 * playlist_spacing.row_factor()).max(18.0);
        let unknown_artist = tr.t("unknown_artist");
        let title_hdr = tr.t("title");
        let artist_hdr = tr.t("artist");
        let rating_hdr = tr.t("rating");
        let duration_hdr = tr.t("duration");
        let rate_hint = tr.t("rate_album_hint");
        let album_fav_add = tr.t("album_fav_add");
        let album_fav_clear = tr.t("album_fav_clear");
        let queue_add = tr.t("queue_add");
        let queue_next_label = tr.t("queue_next");
        let col_widths = |total: f32| -> (f32, f32) {
            let fixed = num_w + star_w + dur_w + gap * 4.0;
            let rest = (total - fixed).max(0.0);
            let artist_w = (rest * 0.28).clamp(0.0, 110.0).min(rest * 0.45);
            let title_w = (rest - artist_w).max(0.0);
            (title_w, artist_w)
        };
        let paint_left = |ui: &mut egui::Ui,
                          rect: egui::Rect,
                          text: &str,
                          color: egui::Color32,
                          size: f32,
                          mono: bool| {
            let font = if mono {
                egui::FontId::monospace(size)
            } else {
                egui::FontId::new(size, playlist_family.clone())
            };
            ui.painter().with_clip_rect(rect).text(
                egui::pos2(rect.left() + 2.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                text,
                font,
                color,
            );
        };

        let (header_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), header_h),
            egui::Sense::hover(),
        );
        let (title_w, artist_w) = col_widths(header_rect.width());
        let cells = [
            (num_w, "#"),
            (title_w, title_hdr.as_str()),
            (artist_w, artist_hdr.as_str()),
            (star_w, rating_hdr.as_str()),
            (dur_w, duration_hdr.as_str()),
        ];
        let mut x = header_rect.left();
        for (i, (w, label)) in cells.iter().enumerate() {
            let cell = egui::Rect::from_min_size(
                egui::pos2(x, header_rect.top()),
                egui::vec2(*w, header_rect.height()),
            );
            let right = i == cells.len() - 1;
            let pos = if right {
                egui::pos2(cell.right() - 2.0, cell.center().y)
            } else {
                egui::pos2(cell.left() + 2.0, cell.center().y)
            };
            ui.painter().with_clip_rect(cell).text(
                pos,
                if right {
                    egui::Align2::RIGHT_CENTER
                } else {
                    egui::Align2::LEFT_CENTER
                },
                *label,
                egui::FontId::new(12.0, playlist_family.clone()),
                theme::TEXT(),
            );
            x += *w;
            if i + 1 < cells.len() {
                ui.painter().vline(
                    x + gap * 0.5,
                    header_rect.y_range(),
                    egui::Stroke::new(1.0_f32, theme::BORDER()),
                );
                x += gap;
            }
        }
        ui.separator();

        let mut play: Option<usize> = None;
        let mut rating_set: Option<(usize, u8)> = None;
        let mut sheet_rating_set: Option<u8> = None;
        let mut queue_action: Option<(usize, bool)> = None;
        let mut sheet_fav_toggle: Option<bool> = None;
        let mut google_query: Option<(String, String)> = None;
        let mut convert_cue = false;
        let google_track = tr.t("google_track");
        let google_album = tr.t("google_album");
        let convert_menu = tr.t("convert_menu");
        let playlist_edit = tr.t("playlist_edit");
        let playlist_locate = tr.t("playlist_locate");
        let mut edit_cue: Option<usize> = None;
        let mut locate_cue: Option<usize> = None;
        let cue_order: Vec<usize> = (0..sheet.tracks.len()).collect();
        self.playlist_hover = ui.rect_contains_pointer(ui.max_rect());
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, sheet.tracks.len(), |ui, range| {
                for i in range {
                    let track = &sheet.tracks[i];
                    let title = track.title.clone();
                    let artist = if track.performer.trim().is_empty() {
                        if sheet.performer.trim().is_empty() {
                            unknown_artist.clone()
                        } else {
                            sheet.performer.clone()
                        }
                    } else {
                        track.performer.clone()
                    };
                    let dur_txt = match track.end_secs {
                        Some(end) => format_time((end - track.start_secs).max(0.0)),
                        None => "—:—".into(),
                    };
                    let selected = self.cue_index == Some(i) || self.cue_marked.contains(&i);
                    let row_id = ui.id().with(("cue_row", i));
                    let (row_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), row_h),
                        egui::Sense::hover(),
                    );
                    let row_resp = ui.interact(row_rect, row_id, egui::Sense::click());
                    if selected || row_resp.hovered() {
                        ui.painter().rect_filled(
                            row_rect,
                            0.0,
                            if selected {
                                theme::palette().bg_selected
                            } else {
                                theme::BG_RAISED()
                            },
                        );
                    }
                    row_resp.context_menu(|ui| {
                        if ui.button(&queue_next_label).clicked() {
                            queue_action = Some((i, true));
                            ui.close_menu();
                        }
                        if ui.button(&queue_add).clicked() {
                            queue_action = Some((i, false));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button(&album_fav_add).clicked() {
                            sheet_fav_toggle = Some(true);
                            ui.close_menu();
                        }
                        if ui.button(&album_fav_clear).clicked() {
                            sheet_fav_toggle = Some(false);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button(&google_track).clicked() {
                            let search_artist = if track.performer.trim().is_empty() {
                                sheet.performer.clone()
                            } else {
                                track.performer.clone()
                            };
                            google_query = Some((title.clone(), search_artist));
                            ui.close_menu();
                        }
                        if ui.button(&google_album).clicked() {
                            let album = if sheet.album.trim().is_empty() {
                                sheet.name.clone()
                            } else {
                                sheet.album.clone()
                            };
                            let album_artist = if sheet.performer.trim().is_empty() {
                                track.performer.clone()
                            } else {
                                sheet.performer.clone()
                            };
                            google_query = Some((album, album_artist));
                            ui.close_menu();
                        }
                        if ui.button(&convert_menu).clicked() {
                            convert_cue = true;
                            ui.close_menu();
                        }
                        if ui.button(&playlist_edit).clicked() {
                            edit_cue = Some(i);
                            ui.close_menu();
                        }
                        if ui.button(&playlist_locate).clicked() {
                            locate_cue = Some(i);
                            ui.close_menu();
                        }
                    });
                    let (title_w, artist_w) = col_widths(row_rect.width());
                    let mut x = row_rect.left();
                    let cell = |x0: f32, w: f32| {
                        egui::Rect::from_min_size(
                            egui::pos2(x0, row_rect.top()),
                            egui::vec2(w, row_h),
                        )
                    };
                    let num_rect = cell(x, num_w);
                    paint_left(
                        ui,
                        num_rect,
                        &format!("{:>3}", i + 1),
                        theme::TEXT_DIM(),
                        11.0,
                        true,
                    );
                    x += num_w + gap;
                    ui.painter().vline(
                        x - gap * 0.5,
                        row_rect.y_range(),
                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                    );
                    let title_rect = cell(x, title_w);
                    paint_left(ui, title_rect, &title, theme::TEXT_BRIGHT(), 13.0, false);
                    x += title_w + gap;
                    ui.painter().vline(
                        x - gap * 0.5,
                        row_rect.y_range(),
                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                    );
                    let artist_rect = cell(x, artist_w);
                    paint_left(ui, artist_rect, &artist, theme::TEXT(), 12.0, false);
                    x += artist_w + gap;
                    ui.painter().vline(
                        x - gap * 0.5,
                        row_rect.y_range(),
                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                    );
                    let rating = track.rating.min(5);
                    let star_rect = cell(x, star_w);
                    let mut star_clicked = false;
                    ui.allocate_new_ui(
                        egui::UiBuilder::new()
                            .max_rect(star_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.set_width(star_w);
                            ui.spacing_mut().item_spacing.x = 1.0;
                            for s in 1u8..=5 {
                                let filled = rating >= s;
                                let glyph = if filled { "★" } else { "☆" };
                                let color = if filled {
                                    theme::ACCENT()
                                } else {
                                    theme::TEXT_DIM()
                                };
                                let r = ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new(glyph).color(color).size(13.0),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text(&rate_hint);
                                if r.clicked() {
                                    star_clicked = true;
                                    let next = if rating == s { 0 } else { s };
                                    rating_set = Some((i, next));
                                }
                                if r.secondary_clicked() {
                                    star_clicked = true;
                                    sheet_rating_set = Some(s);
                                }
                            }
                            let alb = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new("Ⓐ")
                                            .color(theme::TEXT_DIM())
                                            .size(12.0),
                                    )
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_text(&album_fav_add);
                            if alb.clicked() {
                                star_clicked = true;
                                sheet_rating_set = Some(5);
                            }
                            if alb.secondary_clicked() {
                                star_clicked = true;
                                sheet_rating_set = Some(0);
                            }
                        },
                    );
                    x += star_w + gap;
                    ui.painter().vline(
                        x - gap * 0.5,
                        row_rect.y_range(),
                        egui::Stroke::new(1.0_f32, theme::BORDER()),
                    );
                    ui.painter().text(
                        egui::pos2(cell(x, dur_w).right() - 2.0, row_rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        dur_txt,
                        egui::FontId::monospace(11.0),
                        theme::TEXT_DIM(),
                    );
                    let click_on_stars = row_resp
                        .interact_pointer_pos()
                        .map(|p| star_rect.contains(p))
                        .unwrap_or(false);
                    if row_resp.secondary_clicked() && !self.cue_marked.contains(&i) {
                        self.cue_marked.clear();
                        self.cue_marked.insert(i);
                        self.cue_mark_anchor = Some(i);
                    }
                    if row_resp.clicked() && !star_clicked && !click_on_stars {
                        let mods = ui.input(|input| input.modifiers);
                        Self::mark_click(
                            &mut self.cue_marked,
                            &mut self.cue_mark_anchor,
                            &cue_order,
                            i,
                            mods.ctrl || mods.command,
                            mods.shift,
                        );
                    }
                    if row_resp.double_clicked() && !star_clicked && !click_on_stars {
                        play = Some(i);
                    }
                    if row_resp.hovered() || row_resp.contains_pointer() {
                        if let Some(pos) = ui.ctx().pointer_interact_pos() {
                            if title_rect.contains(pos)
                                && text_wider_than(ui, &title, 13.0, title_w - 4.0)
                            {
                                row_resp.show_tooltip_text(&title);
                            } else if artist_rect.contains(pos)
                                && text_wider_than(ui, &artist, 12.0, artist_w - 4.0)
                            {
                                row_resp.show_tooltip_text(&artist);
                            }
                        }
                    }
                }
            });
        if let Some(i) = play {
            self.play_cue(i);
        }
        if let Some((i, rating)) = rating_set {
            self.set_cue_track_rating(i, rating);
        }
        if let Some(rating) = sheet_rating_set {
            self.set_cue_sheet_rating(rating);
        }
        if let Some((i, front)) = queue_action {
            self.enqueue_cue(i, front);
        }
        if let Some((title, artist)) = google_query {
            self.google_search(&title, &artist);
        }
        if convert_cue {
            let jobs = self.convert_sources_for_cue();
            self.open_convert_dialog(jobs);
        }
        if let Some(i) = edit_cue {
            self.open_playlist_edit(true, i);
        }
        if let Some(i) = locate_cue {
            self.locate_cue_folder(i);
        }
        if let Some(add) = sheet_fav_toggle {
            let stars = if add { 5 } else { 0 };
            let count = self
                .cue
                .as_ref()
                .map(|sheet| sheet.tracks.len())
                .unwrap_or(0);
            self.set_cue_sheet_rating(stars);
            if count > 0 {
                self.status_line = if add {
                    self.tr().tf("album_fav_ok", count)
                } else {
                    self.tr().tf("album_fav_cleared", count)
                };
            }
        }
    }
    pub(super) fn draw_dsp_panel(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let mut changed = false;
        let bright = |s: &str| {
            egui::RichText::new(s)
                .color(theme::TEXT_BRIGHT())
                .size(12.0)
        };
        let compact = |s: &str| {
            egui::RichText::new(s)
                .color(theme::TEXT_BRIGHT())
                .size(11.0)
        };
        // No nested ScrollArea — caller (settings) owns scrolling.
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut volume_pos = volume_curve_pos(self.dsp.volume);
        if ui
            .add(
                egui::Slider::new(&mut volume_pos, 0.0..=1.0)
                    .text(bright(&tr.t("volume")))
                    .text_color(theme::TEXT_BRIGHT())
                    .custom_formatter(|pos, _| volume_slider_text(pos))
                    .custom_parser(volume_slider_parse),
            )
            .changed()
        {
            self.dsp.volume = volume_from_curve_pos(volume_pos);
            changed = true;
        }
        changed |= ui
            .add(
                egui::Slider::new(&mut self.dsp.preamp_db, -24.0..=12.0)
                    .text(bright(&tr.t("preamp")))
                    .text_color(theme::TEXT_BRIGHT()),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.dsp.balance, -1.0..=1.0)
                    .text(bright(&tr.t("balance")))
                    .text_color(theme::TEXT_BRIGHT()),
            )
            .changed();
        ui.horizontal(|ui| {
            ui.label(bright(&tr.t("replaygain")));
            let mut mode = self.dsp.replaygain_mode;
            if ui
                .selectable_value(&mut mode, ReplayGainMode::Off, compact(&tr.t("rg_off")))
                .changed()
                || ui
                    .selectable_value(&mut mode, ReplayGainMode::Track, compact(&tr.t("rg_track")))
                    .changed()
                || ui
                    .selectable_value(&mut mode, ReplayGainMode::Album, compact(&tr.t("rg_album")))
                    .changed()
            {
                self.dsp.replaygain_mode = mode;
                changed = true;
                if let Some(idx) = self.selected {
                    if let Some(t) = self.library.tracks.get(idx).cloned() {
                        self.apply_replaygain_for_track(&t);
                    }
                } else {
                    self.dsp.replaygain_gain_db = 0.0;
                    self.dsp.replaygain_peak = 1.0;
                }
            }
        });
        if self.dsp.replaygain_mode != ReplayGainMode::Off {
            ui.label(
                egui::RichText::new(tr.tf2(
                    "rg_applied",
                    format!("{:.2}", self.dsp.replaygain_gain_db),
                    format!("{:.3}", self.dsp.replaygain_peak),
                ))
                .size(11.0)
                .color(theme::TEXT_DIM()),
            );
        }
        ui.separator();
        let pal = theme::palette();
        let eq_btn = |label: &str, selected: bool| {
            let (fill, stroke, text) = if selected {
                (
                    pal.accent,
                    egui::Stroke::new(1.5_f32, pal.text_bright),
                    egui::Color32::from_rgb(255, 255, 255),
                )
            } else {
                (
                    pal.bg_raised,
                    egui::Stroke::new(1.0_f32, pal.border),
                    pal.text,
                )
            };
            egui::Button::new(egui::RichText::new(label).color(text).size(11.0))
                .fill(fill)
                .stroke(stroke)
                .min_size(egui::vec2(0.0, 20.0))
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            changed |= ui
                .checkbox(&mut self.dsp.eq_on, compact(&tr.t("eq")))
                .changed();
            for (key, apply) in [
                (
                    "flat",
                    DspSettings::eq_preset_flat as fn() -> [f32; EQ_BANDS],
                ),
                ("bass", DspSettings::eq_preset_bass),
                ("rock", DspSettings::eq_preset_rock),
                ("vocal", DspSettings::eq_preset_vocal),
                ("classical", DspSettings::eq_preset_classical),
                ("jazz", DspSettings::eq_preset_jazz),
                ("pop", DspSettings::eq_preset_pop),
            ] {
                let selected = self.eq_preset == Some(key);
                if ui.add(eq_btn(&tr.t(key), selected)).clicked() {
                    self.dsp.eq_gains_db = apply();
                    self.eq_preset = Some(key);
                    changed = true;
                }
            }
            if ui
                .add(eq_btn(&tr.t("autoeq_import"), false))
                .on_hover_text(tr.t("autoeq_hint"))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("AutoEq / EQ", &["txt", "csv", "tsv"])
                    .pick_file()
                {
                    match crate::autoeq::import_file(&path) {
                        Ok(imp) => {
                            self.dsp.eq_on = true;
                            self.dsp.eq_gains_db = imp.eq_gains_db;
                            if imp.preamp_db != 0.0 {
                                self.dsp.preamp_db = imp.preamp_db;
                            }
                            self.eq_preset = None;
                            self.status_line = tr.tf("autoeq_ok", &imp.name);
                            changed = true;
                        }
                        Err(e) => {
                            self.status_line = format!("{}: {e:#}", tr.t("autoeq_fail"));
                        }
                    }
                }
            }
        });
        for i in 0..EQ_BANDS {
            let label = if EQ_FREQS[i] >= 1000.0 {
                format!("{:.0}k", EQ_FREQS[i] / 1000.0)
            } else {
                format!("{:.0}", EQ_FREQS[i])
            };
            let band_changed = ui
                .add(
                    egui::Slider::new(&mut self.dsp.eq_gains_db[i], -12.0..=12.0)
                        .text(compact(&label))
                        .text_color(theme::TEXT_BRIGHT()),
                )
                .changed();
            if band_changed {
                self.eq_preset = None;
                changed = true;
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            changed |= ui
                .checkbox(&mut self.dsp.crossfeed, compact(&tr.t("crossfeed")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.surround, compact(&tr.t("surround")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.compressor, compact(&tr.t("compressor")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.alc, compact(&tr.t("alc")))
                .changed();
        });
        if self.dsp.crossfeed {
            changed |= ui
                .add(
                    egui::Slider::new(&mut self.dsp.crossfeed_mix, 0.0..=0.7)
                        .text(compact(&tr.t("xf_mix")))
                        .text_color(theme::TEXT_BRIGHT()),
                )
                .changed();
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            changed |= ui
                .checkbox(&mut self.dsp.mono, compact(&tr.t("mono")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.phase_invert, compact(&tr.t("phase")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.swap_lr, compact(&tr.t("swap_lr")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.subsonic, compact(&tr.t("subsonic")))
                .changed();
            changed |= ui
                .checkbox(&mut self.dsp.ultrasonic, compact(&tr.t("ultrasonic")))
                .changed();
        });
        if changed {
            self.apply_dsp();
        }
    }
    /// The switches for automatic online lookups and for saving into music
    /// folders. Shared by the settings panel and the first-use notice.
    /// Returns true when something changed.
    pub(super) fn online_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());
        let dim = |s: &str| egui::RichText::new(s).color(theme::TEXT_DIM()).small();
        let mut changed = false;
        changed |= ui
            .checkbox(&mut self.online.lookup, bright(&tr.t("online_lookup")))
            .changed();
        ui.label(dim(&tr.t("online_lookup_note")));
        ui.add_enabled_ui(self.online.lookup, |ui| {
            ui.label(bright(&tr.t("online_providers")).small());
            ui.horizontal_wrapped(|ui| {
                for provider in lyrics::LyricsProvider::ALL {
                    let mut on = self.online.uses(provider);
                    if ui
                        .checkbox(&mut on, bright(&tr.t(provider.label_key())))
                        .changed()
                    {
                        self.online.set_provider(provider, on);
                        changed = true;
                    }
                }
            });
        });
        ui.label(dim(&tr.t("online_providers_note")));
        ui.add_space(4.0);
        changed |= ui
            .checkbox(
                &mut self.online.save_to_music_folders,
                bright(&tr.t("online_save")),
            )
            .changed();
        ui.label(dim(&tr.t("online_save_note")));
        changed
    }

    /// Measure every cache folder off the UI thread.
    /// Apply a change to the online switches: save it, and let the current
    /// track look again for what an earlier setting did not allow.
    pub(super) fn online_settings_changed(&mut self) {
        self.mark_settings();
        if !self.online.auto_lookup() {
            return;
        }
        self.cover_miss.clear();
        if self.lyrics.lines.is_empty()
            && self.lyrics_pick == LyricsPick::Auto
            && self.lyrics_query.is_some()
            && !self.online.auto_lyrics_providers().is_empty()
        {
            self.lyrics_need_duration_retry = true;
        }
    }
    /// The "Cache" part of the settings panel: where each cache is, how much
    /// it holds, emptying it, and the size limit.
    pub(super) fn cache_controls(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());
        let dim = |s: &str| egui::RichText::new(s).color(theme::TEXT_DIM()).small();
        ui.label(dim(&tr.t("cache_note")));
        if self.cache_usage.is_none() {
            self.measure_caches();
        }
        let rows = self.cache_usage.clone().unwrap_or_default();
        if rows.is_empty() {
            ui.label(dim(&tr.t("cache_measuring")));
        }
        let working = self.cache_clear_rx.is_some();
        let mut clear: Option<crate::cache::CacheKind> = None;
        egui::Grid::new("cache_grid")
            .num_columns(3)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                for (kind, dir, usage) in &rows {
                    ui.label(bright(&tr.t(kind.label_key())).small())
                        .on_hover_text(dir.display().to_string());
                    ui.label(
                        bright(&tr.tf2(
                            "cache_size",
                            crate::cache::format_bytes(usage.bytes),
                            usage.files,
                        ))
                        .small(),
                    );
                    let confirming = self.cache_confirm == Some(*kind);
                    let label = if confirming {
                        tr.t("cache_clear_confirm")
                    } else {
                        tr.t("cache_clear")
                    };
                    let enabled = usage.files > 0 && !working && !self.cache_busy(*kind);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(enabled, egui::Button::new(bright(&label).small()))
                            .on_hover_text(tr.t(kind.tip_key()))
                            .clicked()
                        {
                            if confirming {
                                clear = Some(*kind);
                            } else {
                                self.cache_confirm = Some(*kind);
                            }
                        }
                        if confirming && ui.button(bright(&tr.t("sep_cancel")).small()).clicked() {
                            self.cache_confirm = None;
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(kind) = clear {
            self.cache_confirm = None;
            self.clear_cache(kind);
        }
        ui.horizontal(|ui| {
            ui.label(bright(&tr.t("cache_limit")).small());
            if ui
                .add(
                    egui::DragValue::new(&mut self.cache_limit_gb)
                        .range(0..=2000)
                        .speed(0.2)
                        .suffix(" GB"),
                )
                .changed()
            {
                self.mark_settings();
            }
            if ui.button(bright(&tr.t("cache_refresh")).small()).clicked() {
                self.measure_caches();
            }
        });
        ui.label(dim(&tr.t("cache_limit_note")));
        let movable = crate::cache::movable_legacy();
        if !movable.is_empty() {
            ui.add_space(4.0);
            if ui
                .button(bright(&tr.t("cache_move")).small())
                .on_hover_text(crate::persist::cache_base().display().to_string())
                .clicked()
            {
                self.move_legacy_caches();
            }
            ui.label(dim(&tr.t("cache_move_note")));
        }
    }

    /// Apply a change to the online switches: save it, and let the current
    /// track look again for what an earlier setting did not allow.
    /// Album preview in the lyrics slot: cover sits above in the centre
    /// panel, this area shows the album's name, details and introduction.
    fn draw_album_info_panel(&mut self, ui: &mut egui::Ui, width: f32, height: f32) {
        let tr = self.tr();
        let album_font = self
            .typography
            .font(crate::typography::TextArea::AlbumInfo)
            .to_string();
        let spacing = self
            .typography
            .spacing(crate::typography::TextArea::AlbumInfo);
        let desc_line_height = spacing.album_line_height(14.0);
        let placeholder_line_height = spacing.album_line_height(13.0);
        let gap = spacing.album_gap_factor();
        let (rect, _response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
        ui.painter().rect_filled(rect, 2.0, theme::BG_PANEL());
        ui.painter()
            .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));
        let Some(album) = self.active_album.clone() else {
            return;
        };
        let info = match &self.album_info {
            AlbumInfoState::Ready(info) => Some(info.clone()),
            _ => None,
        };
        let loading = matches!(self.album_info, AlbumInfoState::Loading);
        let title = info
            .as_ref()
            .map(|info| info.album.trim())
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if !album.album.trim().is_empty() {
                    album.album.clone()
                } else {
                    album
                        .folder
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                }
            });
        let artist = info
            .as_ref()
            .map(|info| info.artist.trim())
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| album.artist.clone());
        let meta_bits: Vec<String> = match info.as_ref() {
            Some(info) => [
                artist,
                info.year.clone(),
                info.genre.clone(),
                info.company.clone(),
            ]
            .into_iter()
            .filter(|text| !text.trim().is_empty())
            .collect(),
            None => [artist]
                .into_iter()
                .filter(|text| !text.trim().is_empty())
                .collect(),
        };
        let meta = meta_bits.join(" · ");
        let desc = info
            .as_ref()
            .map(|info| info.desc.trim().to_string())
            .filter(|text| !text.is_empty());
        let placeholder = if loading {
            tr.t("album_info_loading")
        } else {
            tr.t("album_info_none")
        };
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect.shrink(8.0)), |ui| {
            crate::fonts::scope_area_font(ui, &album_font);
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(tr.t("album"))
                        .color(theme::ACCENT())
                        .small()
                        .strong(),
                );
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(&title)
                        .color(theme::TEXT_BRIGHT())
                        .size(20.0)
                        .strong(),
                );
                if !meta.is_empty() {
                    ui.add_space(4.0 * gap);
                    ui.label(
                        egui::RichText::new(&meta)
                            .color(theme::TEXT_DIM())
                            .size(13.0),
                    );
                }
            });
            ui.add_space(8.0 * gap);
            ui.separator();
            ui.add_space(4.0 * gap);
            ui.label(
                egui::RichText::new(tr.t("album_info_intro"))
                    .color(theme::TEXT_DIM())
                    .small()
                    .strong(),
            );
            ui.add_space(4.0 * gap);
            egui::ScrollArea::vertical()
                .id_salt("album_info_scroll")
                .max_height((height - 96.0).max(40.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match desc.as_deref() {
                        Some(desc) => {
                            ui.label(
                                egui::RichText::new(desc)
                                    .color(theme::TEXT())
                                    .size(14.0)
                                    .line_height(desc_line_height),
                            );
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(&placeholder)
                                    .color(theme::TEXT_DIM())
                                    .size(13.0)
                                    .line_height(placeholder_line_height),
                            );
                        }
                    }
                });
        });
    }

    pub(super) fn draw_lyrics_panel(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        pos: f64,
        snap: &crate::engine::player::PlayerSnapshot,
        info_only: bool,
    ) {
        if self.album_preview_active() {
            self.draw_album_info_panel(ui, width, height);
            return;
        }
        let lyrics_font = self
            .typography
            .font(crate::typography::TextArea::Lyrics)
            .to_string();
        let lyric_spacing = self.typography.spacing(crate::typography::TextArea::Lyrics);
        crate::fonts::scope_area_font(ui, &lyrics_font);
        let tr = self.tr();
        let (rect, panel_response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
        let current_pick = self.lyrics_pick;
        let source_head = tr.t("lyrics_source_head");
        let source_hint = tr.t("lyrics_source_hint");
        let menu_font = theme::palette().small_pt;
        let menu_text = if theme::palette().is_light() {
            egui::Color32::BLACK
        } else {
            theme::TEXT_BRIGHT()
        };
        let mut source_items = vec![
            (LyricsPick::Auto, tr.t("lyrics_source_auto")),
            (LyricsPick::Local, tr.t("lyrics_source_local")),
        ];
        source_items.extend(
            lyrics::LyricsProvider::ALL
                .iter()
                .map(|&provider| (LyricsPick::Online(provider), tr.t(provider.label_key()))),
        );
        let mut picked = None;
        let mut manual_open = false;
        panel_response
            .on_hover_text(source_hint)
            .context_menu(|ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(menu_font));
                ui.style_mut().text_styles.insert(
                    egui::TextStyle::Button,
                    egui::FontId::proportional(menu_font),
                );
                ui.style_mut().text_styles.insert(
                    egui::TextStyle::Small,
                    egui::FontId::proportional(menu_font),
                );
                ui.visuals_mut().override_text_color = Some(menu_text);
                ui.label(
                    egui::RichText::new(&source_head)
                        .strong()
                        .size(menu_font)
                        .color(menu_text),
                );
                ui.separator();
                for (pick, label) in &source_items {
                    let text = egui::RichText::new(label).size(menu_font).color(menu_text);
                    if ui.selectable_label(current_pick == *pick, text).clicked() {
                        picked = Some(*pick);
                        ui.close_menu();
                    }
                }
                ui.separator();
                let manual = egui::RichText::new(tr.t("lyrics_manual"))
                    .size(menu_font)
                    .color(menu_text);
                if ui.button(manual).clicked() {
                    manual_open = true;
                    ui.close_menu();
                }
            });
        if let Some(pick) = picked {
            self.request_lyrics_pick(pick);
        }
        if manual_open {
            self.open_lyrics_manual();
        }
        ui.painter().rect_filled(rect, 2.0, theme::BG_PANEL());
        ui.painter()
            .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect.shrink(8.0)), |ui| {
            if !info_only {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(tr.t("lyrics"))
                            .color(theme::TEXT_BRIGHT())
                            .small()
                            .strong(),
                    );
                    if !self.lyrics_status.is_empty() {
                        ui.label(
                            egui::RichText::new(&self.lyrics_status)
                                .color(theme::TEXT_DIM())
                                .small(),
                        );
                    }
                    if ui
                        .small_button(tr.t("lyrics_manual"))
                        .on_hover_text(tr.t("lyrics_manual_hint"))
                        .clicked()
                    {
                        manual_open = true;
                    }
                    // Timeline nudge: 向前 = earlier (+), 向后 = later (−). Right-click ±0.1s.
                    if self.lyrics.synced && !self.lyrics.lines.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let off = self.lyrics_offset_secs;
                            let off_label = if off.abs() < 0.05 {
                                "0.0s".to_string()
                            } else {
                                format!("{off:+.1}s")
                            };
                            let tip = tr.tf("lyrics_offset_tip", &off_label);
                            if ui
                                .small_button("↺")
                                .on_hover_text(format!("{} · {}", tip, tr.t("lyrics_offset_reset")))
                                .clicked()
                            {
                                self.reset_lyrics_offset();
                            }
                            let fine = tr.t("lyrics_offset_fine");
                            let earlier = ui.small_button("+0.5").on_hover_text(format!(
                                "{} · {} · {}",
                                tip,
                                tr.t("lyrics_offset_earlier"),
                                fine
                            ));
                            if earlier.clicked() {
                                self.nudge_lyrics_offset(0.5);
                            }
                            if earlier.secondary_clicked() {
                                self.nudge_lyrics_offset(0.1);
                            }
                            ui.label(
                                egui::RichText::new(&off_label)
                                    .color(if off.abs() < 0.05 {
                                        theme::TEXT_DIM()
                                    } else {
                                        theme::ACCENT()
                                    })
                                    .small()
                                    .monospace(),
                            );
                            let later = ui.small_button("−0.5").on_hover_text(format!(
                                "{} · {} · {}",
                                tip,
                                tr.t("lyrics_offset_later"),
                                fine
                            ));
                            if later.clicked() {
                                self.nudge_lyrics_offset(-0.5);
                            }
                            if later.secondary_clicked() {
                                self.nudge_lyrics_offset(-0.1);
                            }
                        });
                    }
                });
            }
            if info_only || self.lyrics.lines.is_empty() {
                // No lyrics selected (or none available): metadata only.
                ui.add_space(if info_only { 2.0 } else { 12.0 });
                if let Some(idx) = self.selected {
                    if let Some(t) = self.library.tracks.get(idx) {
                        let unknown = tr.t("unknown_artist");
                        let unknown_album = tr.t("unknown_album");
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(&t.title)
                                    .color(theme::TEXT_BRIGHT())
                                    .size(22.0)
                                    .strong(),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(t.display_artist(&unknown))
                                    .color(theme::TEXT())
                                    .size(15.0),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(t.display_album(&unknown_album))
                                    .color(theme::TEXT_DIM())
                                    .size(14.0),
                            );
                            ui.add_space(10.0);
                            let dur = if t.duration_secs > 0.0 {
                                t.duration_secs
                            } else {
                                snap.duration_secs
                            };
                            let mut parts: Vec<String> = vec![t.format_label(), format_time(dur)];
                            // The library copy is often the 48 kHz probe taken before DoP
                            // opened. While this track is loaded, show the same rate as
                            // the status line and the transport.
                            let playing_this = snap.path.as_ref().is_some_and(|p| p == &t.path);
                            if playing_this && snap.sample_rate > 0 {
                                parts.push(crate::engine::dsd_out::playback_rate_text(
                                    snap.sample_rate,
                                    snap.dsd_direct,
                                ));
                            } else if t.sample_rate_hz > 0 {
                                parts.push(format!("{} Hz", t.sample_rate_hz));
                            }
                            if !(playing_this && snap.dsd_direct) {
                                let depth = t.bit_depth_label();
                                if !depth.is_empty() {
                                    parts.push(depth);
                                }
                            }
                            parts.push(t.channel_label());
                            let meta = parts.join("  ·  ");
                            ui.label(
                                egui::RichText::new(meta)
                                    .color(theme::TEXT_DIM())
                                    .size(13.0),
                            );
                            if !t.genre.is_empty() {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(&t.genre)
                                        .color(theme::TEXT_DIM())
                                        .size(12.0),
                                );
                            }
                            if !self.lyrics_status.is_empty() {
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(&self.lyrics_status)
                                        .color(theme::TEXT_DIM())
                                        .small(),
                                );
                            } else {
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(tr.t("lyrics_none"))
                                        .color(theme::TEXT_DIM())
                                        .small(),
                                );
                            }
                        });
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(tr.t("lyrics_none")).color(theme::TEXT_DIM()),
                            );
                        });
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(tr.t("pick_track")).color(theme::TEXT_DIM()));
                    });
                }
                return;
            }
            // Offset: + earlier (向前), − later (向后).
            // Network results and numbered CUE sidecars store track-relative
            // timestamps; a container-wide sidecar keeps the image timeline.
            let cue_start = self
                .lyrics_query
                .as_ref()
                .and_then(|query| query.start_secs)
                .unwrap_or(0.0);
            let lyric_pos = if self.lyrics_track_relative {
                (pos - cue_start + self.lyrics_offset_secs).max(0.0)
            } else {
                (pos + self.lyrics_offset_secs).max(0.0)
            };
            let active = lyrics::active_line_index(&self.lyrics, lyric_pos);
            let base = self.lyrics_font_size.clamp(12.0, 36.0);
            // All lyric text is one step larger than the stored setting. The
            // active line is two steps larger than the others; in enhanced LRC
            // the current word is another two steps larger than its siblings.
            let inactive_size = (base + 1.0).min(36.0);
            let active_size = (inactive_size + 2.0).min(38.0);
            egui::ScrollArea::vertical()
                .id_salt("lyrics_scroll")
                .max_height(height - 40.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = lyric_spacing.lyrics_gap();
                    for (i, line) in self.lyrics.lines.iter().enumerate() {
                        let is_active = active == Some(i);
                        ui.vertical_centered(|ui| {
                            if is_active && !line.words.is_empty() {
                                // Karaoke-style: highlight the current word by timestamp.
                                let wi = lyrics::active_word_index(line, lyric_pos);
                                let resp = ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    for (j, w) in line.words.iter().enumerate() {
                                        let on = wi == Some(j);
                                        let size = if on {
                                            (active_size + 2.0).min(40.0)
                                        } else {
                                            active_size
                                        };
                                        let mut rt = egui::RichText::new(&w.text).size(size);
                                        if lyric_spacing == crate::typography::LineSpacing::Relaxed
                                        {
                                            rt = rt.line_height(Some(size * 1.45));
                                        }
                                        if on {
                                            rt = rt.color(theme::ACCENT()).strong();
                                        } else {
                                            rt = rt.color(theme::TEXT());
                                        }
                                        ui.label(rt);
                                    }
                                });
                                resp.response.scroll_to_me(Some(egui::Align::Center));
                            } else {
                                let color = if is_active {
                                    theme::ACCENT()
                                } else {
                                    theme::TEXT()
                                };
                                let text = if line.text.is_empty() {
                                    " "
                                } else {
                                    line.text.as_str()
                                };
                                let line_size = if is_active {
                                    active_size
                                } else {
                                    inactive_size
                                };
                                let mut rt = egui::RichText::new(text).color(color).size(line_size);
                                if lyric_spacing == crate::typography::LineSpacing::Relaxed {
                                    rt = rt.line_height(Some(line_size * 1.45));
                                }
                                if is_active {
                                    rt = rt.strong();
                                }
                                let resp = ui.label(rt);
                                if is_active {
                                    resp.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                        });
                    }
                });
        });
        if manual_open && !self.lyrics_manual_open {
            self.open_lyrics_manual();
        }
    }
    pub(super) fn show_staff_popout(&mut self, ctx: &egui::Context) {
        if !self.staff_popout {
            return;
        }
        let mut builder = egui::ViewportBuilder::default()
            .with_title(self.tr().t("staff_popout_title"))
            .with_resizable(true)
            .with_min_inner_size([360.0, 96.0]);
        if self.staff_popout_place {
            builder = builder.with_inner_size([self.staff_popout_w, self.staff_popout_h]);
            self.staff_popout_place = false;
        }
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("staff_popout"),
            builder,
            |ctx, _class| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(theme::BG())
                            .inner_margin(egui::Margin::same(6.0)),
                    )
                    .show(ctx, |ui| {
                        let snap = self.engine.snapshot();
                        self.paint_staff_surface(ui, &snap);
                    });
            },
        );
        if close {
            self.staff_popout = false;
        }
    }
    pub(super) fn paint_staff_surface(
        &mut self,
        ui: &mut egui::Ui,
        snap: &crate::engine::player::PlayerSnapshot,
    ) {
        let dur = snap.duration_secs.max(0.001);
        let live = snap.live_window_secs > 0.0 && !snap.live_wave.is_empty();
        let (cue_origin, cue_len) = self.cue_slider(snap.position_secs, snap.duration_secs);
        let left_t = if live {
            format_time((snap.live_window_start - cue_origin).max(0.0))
        } else {
            format_time((snap.position_secs - cue_origin).max(0.0))
        };
        let right_t = if live {
            format_time((snap.live_window_start + snap.live_window_secs - cue_origin).max(0.0))
        } else {
            format_time(cue_len)
        };
        let mut fit_sel = false;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(&left_t)
                    .color(theme::TEXT_BRIGHT())
                    .monospace()
                    .small(),
            );
            if self.viz_sel.is_some()
                && ui
                    .small_button(self.tr().t("staff_show_sel"))
                    .on_hover_text(self.tr().t("show_sel_tip"))
                    .clicked()
            {
                fit_sel = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(&right_t)
                        .color(theme::TEXT_BRIGHT())
                        .monospace()
                        .small(),
                );
            });
        });
        if fit_sel {
            self.fit_view_to_selection();
        }
        let progress = if live {
            ((snap.position_secs - snap.live_window_start) / snap.live_window_secs.max(0.001))
                .clamp(0.0, 1.0) as f32
        } else {
            ((snap.position_secs - cue_origin) / cue_len.max(0.001)).clamp(0.0, 1.0) as f32
        };
        let (inset_l, inset_r) = viz_time_insets(ui);
        let mut plot_inset_l = inset_l;
        let staff_h = ui.available_height().max(48.0);
        let (gram_rect, gram_resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), staff_h),
            egui::Sense::click_and_drag(),
        );
        let origin = self.score_origin(snap.path.as_deref());
        let (page_start, page_secs, staff_progress) = if live {
            (
                (snap.live_window_start - origin).max(0.0),
                snap.live_window_secs.max(0.05),
                progress,
            )
        } else {
            let span = (dur - origin).max(0.05);
            let rel = (snap.position_secs - origin).max(0.0);
            (0.0, span, (rel / span).clamp(0.0, 1.0) as f32)
        };
        let saved = self.score.as_ref().filter(|score| score.has_notes());
        let saved_contour = saved
            .map(|score| score::contour_window(score, page_start, page_secs, score::PAGE_COLS));
        let saved_runs = saved
            .filter(|score| score.vibrato_strength() == self.vibrato_strength())
            .map(|score| score::runs_window(score, page_start, page_secs, score::PAGE_COLS));
        let mut contour = if let Some(contour) = saved_contour.as_ref() {
            contour.clone()
        } else if live && !snap.live_pitch.hz.is_empty() {
            snap.live_pitch.clone()
        } else {
            snap.pitch.clone()
        };
        self.blank_pitch_cuts(&mut contour, page_start, page_secs);
        let jianpu_key = match self.staff_key_override_pc {
            Some(pc) => Some(crate::engine::pitch::KeyEstimate {
                tonic_pc: pc,
                minor: self.staff_key_override_minor,
            }),
            None => self.key_estimate,
        };
        let sig_count = jianpu_key
            .map(|k| crate::engine::pitch::key_signature(k.tonic_pc, k.minor).count)
            .unwrap_or(0);
        if self.staff_notes || self.staff_jianpu || sig_count > 0 {
            plot_inset_l = staff_clef_inset(
                ui,
                gram_rect,
                self.f0_min_hz,
                self.f0_max_hz,
                self.staff_min_hz,
                self.staff_max_hz,
                self.staff_ledger_above,
                self.staff_ledger_below,
                sig_count,
                self.staff_notes || self.staff_jianpu,
            )
            .max(inset_l);
        }
        draw_staff_band(
            ui,
            gram_rect,
            &contour,
            staff_progress,
            self.f0_min_hz,
            self.f0_max_hz,
            self.staff_min_hz,
            self.staff_max_hz,
            self.staff_notes,
            self.vibrato_strength(),
            self.staff_jianpu,
            jianpu_key,
            plot_inset_l,
            inset_r,
            saved_runs.as_deref(),
            self.score_selected,
            self.staff_ledger_above,
            self.staff_ledger_below,
            page_start,
            page_secs,
            self.align.as_ref(),
            self.staff_lyrics,
            self.staff_pinyin_tone,
        );
        self.paint_viz_selection(ui, gram_rect, plot_inset_l, inset_r, live, snap, dur);
        self.staff_context_menu(&gram_resp, ui.ctx());
        if let Some(seek) = self.handle_viz_pointer(
            ui,
            &gram_resp,
            gram_rect,
            plot_inset_l,
            inset_r,
            live,
            snap,
            dur,
            false,
        ) {
            let mut picked = false;
            if let Some(score) = self.score.as_ref().filter(|score| score.has_notes()) {
                let t = (seek - origin).max(0.0);
                if let Some(index) = score::note_at(score, t) {
                    self.score_selected = Some(index);
                    picked = true;
                }
            }
            if !picked {
                self.engine.send(EngineCommand::Seek(seek.max(0.0)));
            }
        }
    }
}
