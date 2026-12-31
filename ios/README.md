# CHIFI iPhone 播放器

这是 CHIFI Studio 的手机播放器。拾韵、分轨、对齐和曲谱仍留在桌面版。音乐留在 NAS 上，手机通过 SMB 读取，不把音频下载到手机；导入的曲库列表会保存在手机上，重新打开时自动恢复。

## 能做什么

- 连接一台或多台 NAS 的 SMB 共享。导入新目录时追加曲目，已有曲目保留；重启后恢复上次的曲库和上次播放位置
- 曲库按文件夹、艺人、专辑组织，并有收藏、最近播放、高分曲目和播放列表
- 直接播放常见格式，以及 SACD ISO、DSF、DFF、FLAC、WAV、MP3、WMA
- CUE 分轨、本地与在线歌词、逐字歌词高亮（`<mm:ss.xx>` 和行内 `[mm:ss.xx]` 不会显示成时间）、歌词时间偏移、歌词字号、音量、十段均衡、ReplayGain
- 播放页右上角可切换「歌词模式」，隐藏封面、歌曲信息、评分和采样率，把空间留给歌词
- 编辑显示用的标题和艺人，专辑可打星，并可从 iTunes、Deezer 查找专辑资料（只改手机上的显示，不写回 NAS）
- 打开、保存和导出 M3U / M3U8 播放列表
- 后台播放和锁屏控制
- 输出走手机喇叭和蓝牙。设置里的「USB-C 转接头 / 耳放」可在接上解码器时跟随源采样率或使用固定速率，最高 384 kHz；超过上限的曲目会降采样。界面显示当前设备和实际打开的输出速率。iOS 不能独占输出，也不能保证转接头一定打开所请求的速率。拔掉耳机或转接头时会暂停，避免声音改从手机喇叭播出
- 模拟器如果打不开系统音频输出，播放时钟、歌词和均衡仍会继续走，只是没有声音。真机走 AVAudioEngine

DSD64 会转成 88.2 kHz PCM。更高的 DSD 速率会先收到 88.2 kHz 再播放。WMA 使用 `karbon-audio` 的 LGPL 解码。

这一版不做 UPnP、投送、独占输出、DoP 和原生 1-bit。iOS 公开音频接口只接受系统混音后的 PCM。部分 USB-C 解码器会被 iOS 标成有线耳机，播放器同样会为它请求源采样率。

应用控制的是采样率；位深由 iOS 与 USB 解码器协商，应用不提供独立的 16/24/32-bit 输出选择。

## 构建

需要 Rust、Xcode 和 XcodeGen。

```bash
./ios/build-sim.sh
```

模拟器安装包在 `ios/build/Build/Products/Debug-iphonesimulator/CHIFIPlayer.app`。

真机需要自己的签名，并把引擎换成 `aarch64-apple-ios`：

```bash
cd ios/engine
cargo build --release --target aarch64-apple-ios
```

然后在 Xcode 里把 `CHIFI_ENGINE_LIB` 指到 `ios/engine/target/aarch64-apple-ios/release`。
