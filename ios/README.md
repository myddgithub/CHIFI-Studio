# CHIFI iPhone 播放器

这是 CHIFI Studio 的手机播放器。拾韵、分轨、对齐和曲谱仍留在桌面版。音乐留在 NAS 上，手机通过 SMB 读取，不把曲库存到手机里。

## 能做什么

- 连接一台或多台 NAS 的 SMB 共享。导入新目录时追加曲目，已有曲目保留
- 曲库按文件夹、艺人、专辑组织，并有收藏、最近播放、高分曲目和播放列表
- 直接播放常见格式，以及 SACD ISO、DSF、DFF、FLAC、WAV、MP3、WMA
- CUE 分轨、本地与在线歌词、歌词时间偏移、歌词字号、音量、十段均衡、ReplayGain
- 编辑显示用的标题和艺人，专辑可打星，并可从 iTunes、Deezer 查找专辑资料（只改手机上的显示，不写回 NAS）
- 打开、保存和导出 M3U / M3U8 播放列表
- 后台播放和锁屏控制
- 输出走手机喇叭和蓝牙。接 USB 解码器时，会请求源采样率，界面显示实际打开的输出速率
- 模拟器如果打不开系统音频输出，播放时钟、歌词和均衡仍会继续走，只是没有声音。真机走 AVAudioEngine

DSD64 会转成 88.2 kHz PCM。更高的 DSD 速率会先收到 88.2 kHz 再播放。WMA 使用 `karbon-audio` 的 LGPL 解码。

这一版不做 UPnP、投送、独占输出、DoP 和原生 1-bit。iOS 公开音频接口只接受系统混音后的 PCM。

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
