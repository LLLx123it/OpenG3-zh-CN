<div align="center">

<img src="docs/media/hero.webp" alt="OpenG3 —— 大疆 Goggles 3 的开源 mod 平台" width="100%">

### 本仓库是 [LeZed97/OpenG3](https://github.com/LeZed97/OpenG3) 的中文派生版

原始项目、全部核心功能与技术方案均由 **LeZed97** 开发，原仓库：<https://github.com/LeZed97/OpenG3>。
**特别感谢原作者的开源与分享**，没有它就没有这个中文化版本。
本仓库只做界面汉化与若干功能增强，改动清单见 [CHANGES.zh-CN.md](CHANGES.zh-CN.md)，许可证沿用上游 **AGPL-3.0**。

<br><br>

<a href="LICENSE"><img alt="许可证：AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-FF9628?style=for-the-badge&labelColor=1B1924"></a>
<a href="#快速开始"><img alt="Windows：已就绪" src="https://img.shields.io/badge/windows-ready-FF9628?style=for-the-badge&labelColor=1B1924"></a>
<a href="#寻求帮助"><img alt="macOS：寻求帮助" src="https://img.shields.io/badge/macos-help_wanted-6E6A7C?style=for-the-badge&labelColor=1B1924"></a>
<a href="#快速开始"><img alt="Goggles 3 固件 01.00.1600" src="https://img.shields.io/badge/goggles_3-fw_01.00.1600-FF9628?style=for-the-badge&labelColor=1B1924"></a>
<a href="#从源码构建"><img alt="使用 Rust 与 C 构建" src="https://img.shields.io/badge/built_with-rust_%C2%B7_c-FF9628?style=for-the-badge&labelColor=1B1924"></a>

**[为什么做 OpenG3](#为什么做-openg3)** &nbsp;·&nbsp; **[作者的话](#作者的话)** &nbsp;·&nbsp; **[功能特性](#功能特性)** &nbsp;·&nbsp; **[桌面套件](#桌面套件)** &nbsp;·&nbsp; **[OBS 用的 Studio](#obs-用的-studio)** &nbsp;·&nbsp; **[工作原理](#工作原理)** &nbsp;·&nbsp; **[各个 mod](#各个-mod)** &nbsp;·&nbsp; **[寻求帮助](#寻求帮助)** &nbsp;·&nbsp; **[快速开始](#快速开始)** &nbsp;·&nbsp; **[请我喝杯咖啡](#请我喝杯咖啡)** &nbsp;·&nbsp; **[下载](#下载)** &nbsp;·&nbsp; **[从源码构建](#从源码构建)** &nbsp;·&nbsp; **[参与贡献](#参与贡献)** &nbsp;·&nbsp; **[联系方式](#联系方式)** &nbsp;·&nbsp; **[安全与法律](#安全与法律)** &nbsp;·&nbsp; **[致谢](#致谢)** &nbsp;·&nbsp; **[许可证](#许可证)**

</div>

<br>

> 本文件是 [README.md](README.md) 的中文翻译，便于中文读者阅读。两者如有出入，以英文原文为准。

## 为什么做 OpenG3

Goggles 3 是一台出色的 FPV 显示设备，但它的接口是封闭的。OpenG3 把它打开——**安全、可还原，并且不重新分发大疆的固件或库文件。**

**持久化是打开其他一切的那把钥匙。** 难住所有人的从来不是主题或视频流，而是让我们自己的代码**在每次开机时**都能在眼镜里加载起来——不插电脑、在该设备自身的安全策略之下——并且能把这些代码全部清理干净。OpenG3 做的正是这件事：它自带 **mod loader（模块加载器）**，每次开机启动，由看门狗守护，一键即可移除。

这扇门一打开，**眼镜硬件能做的几乎任何事都可以变成一个 mod。** 主题化界面、LiveView、Studio、电脑投屏、画中画叠加和警告过滤只是建立在这个基础之上的**第一批 mod**：加一个新功能就是加一个新 mod，而不是找一条进入设备的新路子。

<img src="docs/media/mods-menu.webp" alt="OpenG3 在眼镜自身设置里新增的 Mods 菜单" width="100%">

## 作者的话

我在 **2026 年 11 月 18 日**开始做 OpenG3，首要目标只有一个：让 mod 能扛过重启。让我的代码在每次开机时都在眼镜里加载起来——不借助电脑、在设备自身的安全策略之下、并且随时能安全回到原厂状态——占掉了大部分时间。这是我最为自豪的部分，据我所知，这也是**大疆 Goggles 3 上的第一个开源开机持久化方案**。

我把项目公开的时间比原计划提前了。我知道有团队在做和我类似的项目，而我的目标是在他们之前把 OpenG3 以开源形式发布，**包含模拟视频模式**。他们几天前发布了模拟模式，所以我选择现在就发布——以确保第一个公开记录开机持久化方案。剩下的工作本来也做完了：只差模拟模式，或许还有把电脑投屏打磨到真正完美，尽管它现在跑得已经很好。

说明一下：这些全是我一个人做的，我确实想按自己的方式把它想透。OpenG3 来自我在自己那台眼镜上的研究；它参考的少数公开资料已在[下文](#致谢)标注出处。

我可能会在 **2027 年 1 月初**重新接着做模拟模式。在那之前，我的研究都写在 [docs/ANALOG.md](docs/ANALOG.md) 里：如果你在自己那边把它跑通了，非常欢迎提交 pull request。

我手头只有一台 **DJI Avata 2** 和一副 **Goggles 3** 用来测试这一切。所以我还没有验证所有功能——主题、OSD 等等——在 **O4 Air Unit Pro** 或眼镜能配对的其它无人机与天空端上是否都能正常工作。如果有人愿意用 pull request 接手这部分，我会非常高兴。

## 功能特性

<table>
<tr>
<td width="33%" valign="top">
<img src="docs/media/icons/persist.svg" width="40" alt=""><br>
<b>持久的 mod</b><br>
mod 在每次开机时自行加载——不需要电脑，也不用重新运行任何东西——代价是开机时间多约 5 秒。如果某次启动出问题，看门狗会回退到原厂状态，一键即可恢复到原始眼镜。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/themes.svg" width="40" alt=""><br>
<b>主题与 OSD</b><br>
菜单与 OSD 主题、免费字体、字体颜色、曲面 OSD、准星颜色以及你自己的壁纸——从应用或眼镜自带的 <i>Mods</i> 菜单设置，即时生效。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/liveview.svg" width="40" alt=""><br>
<b>LiveView 与遥控</b><br>
把眼镜画面实时显示在电脑上，H.264 和 H.265 均由显卡解码，并提供可点击的屏幕遥控来操作眼镜按键。
</td>
</tr>
<tr>
<td width="33%" valign="top">
<img src="docs/media/icons/studio.svg" width="40" alt=""><br>
<b>OBS 用的 Studio</b><br>
无人机自己的码流，不做二次编码（解锁后超过 60 Mbit/s），另加一层只包含你挑选的 OSD 元素的透明图层。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/mirroring.svg" width="40" alt=""><br>
<b>电脑投屏</b><br>
任意电脑窗口全屏显示在眼镜里，最高 100 帧/秒——眼镜屏幕会切换到 60 或 100 Hz 以匹配你的电脑，画面在显卡上编码、由眼镜自己的视频链路播放。为模拟器而生。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/overlay.svg" width="40" alt=""><br>
<b>叠加画面（Overlay）</b><br>
把眼镜自带的摄像头——或一个电脑窗口，最高 60 帧/秒——以小窗形式叠在界面角落。
</td>
</tr>
<tr>
<td width="33%" valign="top">
<img src="docs/media/icons/warnings.svg" width="40" alt=""><br>
<b>警告过滤</b><br>
自行选择隐藏哪些大疆的警告弹窗：在眼镜的 <i>Mods</i> 菜单里，每条消息对应一个开关。所有消息默认都会显示，直到你把它关掉，而且你的选择能扛过重启。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/usbc.svg" width="40" alt=""><br>
<b>USB-C 电脑模式</b><br>
一根 USB-C ↔ USB-C 线同时负责数据传输和充电，适合长时间使用——在眼镜的 <i>Mods</i> 菜单里开启。
</td>
<td width="33%" valign="top">
<img src="docs/media/icons/latency.svg" width="40" alt=""><br>
<b>实测延迟</b><br>
LiveView、无人机视频、Studio（包括它在 OBS 中显示的数值）、电脑投屏和叠加画面，各自实时显示自己的延迟（毫秒）；在 LiveView 打开时，电脑投屏（无论全屏还是叠加窗口）的延迟会一直测量到眼镜的屏幕。
</td>
</tr>
</table>

## 桌面套件

<img src="docs/media/suite.webp" alt="OpenG3 与 OpenG3 Bridge 并列展示" width="100%">

| 应用 | 用途 | 功能 |
|---|---|---|
| **OpenG3** | 你的电脑 | 安装带开机持久化的 mod，并能干净地移除 · 所有 mod 设置即时生效 · LiveView 与 Studio · 电脑投屏 · 叠加画面 |
| **OpenG3 Bridge** | 直播工作站的电脑 | **只负责 Studio 码流，其它一概不做。** 显示眼镜状态、你挑选的 OSD 元素和 OBS 窗口——不安装、不改 mod 设置、没有 LiveView、没有遥控、不需要重启。它会自行把眼镜切到 ADB 并启动采集——当你停止输出或关闭应用时再把它停下：插上已经装好 mod 的眼镜就能直接开播 |

两者都是单文件可执行程序，内部包含全部依赖（包括 adb），并共用一个引擎——**OpenG3 Core**。它们会**自我更新**：新版本发布时会弹出一个窗口列出更新说明，点击 **Update now** 即下载、校验、替换并重新打开应用——没有这一步点击，什么都不会被安装。两者也会显示眼镜上 **mod 的版本**，当它比应用旧时以橙色标出。

**OpenG3 Bridge 刻意做得极简。** 它只管理一件事——通往 OBS 的 Studio 码流——所以没什么要学、也没什么会被弄坏：一个轻巧简单的应用，可以放心交给专业导播或控制室使用。插上已经带 mod 的眼镜，挑好 OSD 元素，然后开播。所有安装、调参和飞行相关控制都在主应用里，不挡导播的路。

## OBS 用的 Studio

<img src="docs/media/studio.webp" alt="OpenG3 与 OpenG3 Bridge 都会打开同一个 OpenG3 Studio 窗口对接 OBS" width="100%">

Studio 把无人机视频**按眼镜收到的原样**送出——H.264 或 H.265，不做二次编码——另加一层独立的透明图层，**只包含你选择的 OSD 元素**，样式可为眼镜原有外观或你自定义的颜色。接入 OBS 有三种方式：

| 在 OBS 中 | 来源 | 优点 |
|---|---|---|
| **OBS 窗口** | *窗口采集* → “OpenG3 Studio” | 响应最快：视频与元素已在 GPU 上合成并解码，比眼镜慢几十毫秒 |
| **视频** | *媒体源* → `tcp://127.0.0.1:9100` | 完全原始的码流（MPEG-TS）——OBS 的播放器会缓冲约一秒 |
| **OSD 图层** | *浏览器*，1920×1080 → `http://127.0.0.1:9101` | 一层透明图层，叠在视频之上 |

- OBS 可以随时接入，即使正在飞行中。**Start picture** 会在画面损坏或有播放器在等待时，从一个完整画面重新开始推流（此时眼镜画面会冻结半秒：请让无人机处于地面状态）。
- **传输参数**——编码格式、画面尺寸、帧率、Mbit/s 和延迟——可以作为独立的 OSD 元素叠加显示在视频上。
- 当菜单或对话框在眼镜上遮住 OSD 时，这些元素会保持最后一帧画面。
- 两个服务都只监听**本机**（`127.0.0.1`）。
- 无人机在地面时会限制其码率；解锁之后才会跑满速率。

## 工作原理

<img src="docs/media/architecture.webp" alt="OpenG3 工作方式：眼镜里的 loader、通过 USB 连接的桌面应用、OBS" width="100%">

- **Loader。** OpenG3 自带的 loader 通过预加载（`LD_PRELOAD`）注入眼镜的界面进程，并逐个启动 mod；mod 通过函数拦截来改变界面行为。不刷写任何固件镜像，也绝不触碰大疆的无线链路。
- **开机持久化。** 在眼镜开机时会加载的一个库里加入一小段 constructor。那个库是大疆的，所以 OpenG3 从不随包分发它：安装器会提取**你自己设备上**的那份副本，校验它正是它认识的那个版本（SHA-256），在你的电脑上打补丁，再推回设备。如果界面没能起来，开机看门狗会回退到原厂状态，而 **Uninstall** 会把原始文件放回去。
- **与电脑的连接。** 一切都通过 USB 上的 ADB 传输。眼镜每次开机都会以正常 USB 模式启动；应用通过大疆自己的 USB 接口把它切到 ADB（在一台电脑上首次使用时，Windows 会提示安装一次 WinUSB 驱动）。

更多内容见 [ARCHITECTURE.md](docs/ARCHITECTURE.md) 和 [PROVISIONING.md](docs/PROVISIONING.md)。

## 各个 mod

每一项功能都是一个 **mod**：一个由 loader 预加载进眼镜某个自身进程的小型库。每个 mod 都可以单独开关，它们只通过函数拦截来改变眼镜的行为——不刷写固件，也绝不触碰无线链路。

### 基础 —— 让其他一切成为可能

| Mod | 运行位置 | 作用 |
|---|---|---|
| **开机持久化** | 每次开机 | 一段小型 constructor，被加进你自己那份“眼镜开机时加载的库”的副本中，用来启动 OpenG3 的 launcher；如果界面没能起来，看门狗会回退到原厂状态，一键即可恢复原始文件。 |
| **Loader** · `openg3_loader.so` | 界面进程（`dji_glasses`） | 在所有 mod 之前预加载，逐个启动它们，并为它们提供眼镜的 *设置 › Mods* 菜单。它本身不注入任何东西。 |

### 界面

| Mod | 运行位置 | 作用 |
|---|---|---|
| **Control** · `mod_control.so` | 界面进程 | 眼镜自带的 *设置 › Mods* 页面——外观、叠加画面、Studio 输出、USB-C 电脑模式——以及**警告过滤**：每条到目前为止出现过的大疆警告消息对应一个开关，默认全部显示，直到你把它关掉。它还负责切换 USB-C 角色并启动电脑投屏播放器。 |
| **Theme** · `mod_theme.so` | 界面进程 | 字体、菜单与 OSD 主题、文字颜色、曲面 OSD 和准星颜色；替换后的字体保留大疆的字形度量，所以布局永远不会错位。它还绘制叠加画面的角落窗口（摄像头或电脑窗口），并复制 Studio 所需的 OSD 元素。 |
| **Wallpaper** · `openg3_bitmap.so` | 界面进程 | 你自己的主屏图片：当你设置壁纸时，大疆那些只读的界面图片会从一个可写副本中提供。 |

### 视频

| Mod | 运行位置 | 作用 |
|---|---|---|
| **Tap** · `openg3_tap.so` | 媒体服务（`dji_media_server`） | LiveView 与 Studio 的数据来源：它把帧从大疆自己的视频管线复制给一个本机读取方——从不重新编码，也从不阻塞大疆的线程。 |
| **电脑投屏播放器** · `sim_receiver` | 独立进程 | 通过眼镜的硬件解码器和显示层，把一个电脑窗口以最高 100 帧/秒全屏播放。 |
| **Relay** · `g3stream` | 独立进程，走 ADB | 把抓取到的视频和 OSD 元素送到电脑，应答延迟时钟，并在屏幕遥控需要时按下眼镜的按键。 |

### 视频如何流动 —— LiveView 与 Studio

```text
  无人机 ── O4 图传 ──▶  大疆 Goggles 3
                              │
                              ▼
                       dji_media_server  ◀── openg3_tap.so（OpenG3 mod）
                              │  拷贝大疆自身管线的两个位置：
                              │  不重新编码，也不让大疆的线程等待
                              │
       ┌──────────────────────┴──────────────────────┐
       ▼                                             ▼
  分享编码器（LiveView，重新编码）        无人机原始视频（H.264 / H.265，未经改动）
       └──────────────────────┬──────────────────────┘
                              ▼
              g3stream --capture（+ 来自 mod_theme 的 OSD 元素）
                              │
                              │  adb forward 隧道 · 单条 USB 流
                              ▼
                      PC · OpenG3 Core
       ┌──────────────────────┴──────────────────────┐
       ▼                                             ▼
   LiveView                                        Studio
  GPU 解码窗口                       :9100  视频（MPEG-TS），按收到的原样
  + 屏幕遥控                         :9101  OSD 图层（你挑选的元素）
                                     OBS 窗口（已解码，元素已就位）
                                                     │
                                                     ▼
                                                    OBS
```

- **LiveView** 用的是大疆的分享编码器：眼镜会为它重新编码自己的屏幕，OpenG3 会限制它的码率，好给 Studio 在带宽上留出余量。
- **Studio** 是无人机自己的码流，原封不动——眼镜收到的正是那个 H.264 或 H.265，解锁后超过 60 Mbit/s。
- **两者共用一条 relay**，LiveView 优先，所以预览始终响应及时。Studio 关闭时，无人机的帧不会被发送——只发送它们的大小与时间戳，这样电脑端仍能显示无人机的帧率、码率和延迟。

## 寻求帮助

OpenG3 已经做到了我最初设定的目标。以下是还没完成的部分——如果你想接手其中某一项，请先开一个 issue 说明，再提交 pull request（请先读 [CONTRIBUTING.md](CONTRIBUTING.md)）：

| 事项 | 从哪里开始 |
|---|---|
| 两个应用的 **macOS** 版本 | 引擎、界面和设备代码已经能为 macOS 构建（`scripts/check.sh` 会检查）；缺的是视频部分（VideoToolbox 解码、电脑投屏所需的 ScreenCaptureKit 采集）、macOS 版 adb 以及应用包。见 [ARCHITECTURE.md](docs/ARCHITECTURE.md) → Portability。 |
| **模拟视频模式** | 只涉及显示，不涉及射频。我目前的研究在 [ANALOG.md](docs/ANALOG.md)；我可能会在 2027 年 1 月初接着做，也欢迎有人先一步提交 pull request。 |
| **导入自己的主题** | 你自己的菜单与 OSD 主题，从应用中选择并推送到眼镜，和内置主题一样处理（[assets/themes](assets/themes)）。 |
| **导入自己的字体** | 把自有字体加入安装器放到眼镜上的字体库（[assets/fonts](assets/fonts)）。 |
| **Goggles N3 与 Goggles 2** | 在大疆其它眼镜上跑同样的 mod：它们的固件、库函数和启动方式都不同。 |

## 快速开始

> [!NOTE]
> 请从[最新发行版](#下载)获取应用，或[从源码构建](#从源码构建)。

**你需要**：一台 Windows 10 或 11 电脑、固件为 **01.00.1600** 的 DJI Goggles 3，以及一根 **USB-A 转 USB-C** 数据线（另外，Studio 还需要 OBS Studio）。

**关于你的电脑。** OpenG3 是在一台搭配 AMD Radeon 显卡的电脑上开发的。电脑投屏会使用显卡提供的任意 H.264 编码器——NVIDIA、AMD 或 Intel——如果都打不开，则使用 Windows 自带的软件编码器，速度慢一些但每台电脑上都有；应用会显示它用的是哪一个。非常欢迎来自 Intel 和 NVIDIA 电脑的反馈。100 帧/秒的电脑投屏需要 Windows 11 24H2 或更新版本（更早版本采集窗口最多约 60 帧/秒），而 OpenG3 自己的视频窗口使用微软的 *HEVC 视频扩展*（Microsoft Store 有；很多电脑上已经装好了）来解码无人机的 H.265 视频。

> [!TIP]
> **请用 USB-A 转 USB-C 线安装。** 出厂状态下眼镜的 USB-C 口是反着用的——它把视频*发给*手机——所以 USB-C 转 USB-C 线并不能把它连到电脑上。mod 装好之后，打开 **USB-C 电脑模式**：从那时起，一根 USB-C 转 USB-C 线就能同时传输数据和充电。

1. **插上眼镜、开机，然后打开 OpenG3。**
2. **第一次在这台电脑上使用？** 点击 **Switch to ADB mode** 并接受 Windows 弹出的一次提示（WinUSB 驱动）。之后 OpenG3 会自行把眼镜切到 ADB。
3. **安装 mod 与持久化。** 眼镜会带着 mod 重启——之后每次开机都会保留，只比原厂开机多约 5 秒。安装器会先把你眼镜上的库与它认识的那份比对，如有差异就在动手改动之前停下。
4. **让它变成你自己的**：在 *Mod settings* 里或眼镜自带的 *设置 › Mods* 里调整主题、字体、颜色、OSD、壁纸、叠加画面、USB-C 电脑模式，以及你想隐藏的警告。
5. **LiveView 与 Studio。** 在 OpenG3 里点击 **Open LiveView & Studio**。把 **Studio 输出**（眼镜上的 *设置 › Mods*）保持**关闭**：这样 LiveView 和 Studio 背后的采集就不会一直运行，能省下眼镜的资源。当你打开 LiveView 或 Studio 时它会自行启动，关闭时又会停止。
6. **要从直播工作站的电脑开播？** 在那台机器上运行 **OpenG3 Bridge**：它会连接已装 mod 的眼镜并为 OBS 提供画面。
7. **有新版本了？** 应用会自己提示：点击 **Update now**，应用会下载、校验、替换自身并重新打开。之后看一下顶部的 mod 状态：它显示 mod 安装时的版本，当它比应用旧时会变成橙色——在 OpenG3 里点击 **Reinstall mods**（你的设置会保留），这样眼镜上的 mod 就能和应用程序匹配。
8. **改主意了？** **Uninstall, clean & reboot** 会移除所有 OpenG3 文件并把原始库放回去：眼镜回到原厂开机状态。用 DJI Assistant 重刷固件始终是最终兜底方案。

## 请我喝杯咖啡

OpenG3 是免费的，也是用我自己的时间做出来的。如果它对你有用，一杯咖啡能帮它走得更远：

<a href="https://paypal.me/zedperf"><img alt="在 PayPal 上请我喝杯咖啡" src="https://img.shields.io/badge/buy_me_a_coffee-paypal.me%2Fzedperf-FF9628?style=for-the-badge&logo=paypal&logoColor=white&labelColor=1B1924"></a>

**[paypal.me/zedperf](https://paypal.me/zedperf)** —— 谢谢！

## 下载

**[从最新发行版下载 OpenG3 与 OpenG3 Bridge](https://github.com/LeZed97/OpenG3/releases/latest)** —— `openg3.exe` 和 `openg3-bridge.exe`，适用于 Windows 10 和 11。每个都是自带全部依赖的单文件：无需安装，之后还会自我更新。

这些可执行文件没有代码签名，所以首次启动时 Windows SmartScreen 可能提示《Windows 已保护你的电脑》：点击 **更多信息**，再点 **仍要运行**。

## 从源码构建

你需要 Rust（stable）、`aarch64-unknown-linux-musl` 目标、Android NDK **r27c**，以及一个 POSIX shell（Windows 上用 Git Bash）。

```sh
# 完整发行版：先构建眼镜端，再构建内嵌这些产物的两个桌面应用
NDK=/path/to/android-ndk-r27c sh scripts/build-release.sh

# 推送前在本地跑的全部检查（本项目没有云端 CI）
NDK=/path/to/android-ndk-r27c sh scripts/check.sh
```

`check.sh` 会以 `-D warnings` 运行 clippy、运行测试和各项构建——包括一次不带 Windows 媒体代码的构建，以及在安装了 `aarch64-apple-darwin` 目标的情况下，对两个应用做一次 **macOS 编译检查**（在 Mac 上原生进行，或在 Windows 和 Linux 上借助 NDK 的 clang 进行）。

### 仓库结构

| 路径 | 内容 |
|---|---|
| [`desktop/openg3`](desktop/openg3) | 主应用——安装器、mod 设置、LiveView 与 Studio、电脑投屏 |
| [`desktop/openg3-bridge`](desktop/openg3-bridge) | 直播工作站电脑上的应用 |
| [`desktop/openg3-core`](desktop/openg3-core) | 共享引擎：ADB 与 USB、Studio、共享界面、GPU 解码、更新 |
| [`goggles`](goggles) | 设备端的 loader 与 mod（C，Android NDK）以及 `g3stream` relay（Rust） |
| [`assets`](assets) | 免费字体（SIL OFL）、主题、壁纸和图标 |
| [`docs`](docs) | 架构、设备配置、安全说明、模拟模式研究 |

## 参与贡献

欢迎提交 issue 和 pull request。请先读 [CONTRIBUTING.md](CONTRIBUTING.md)：只使用英语、绝不包含任何大疆固件或库、遵守 [SAFETY.md](docs/SAFETY.md) 中的防变砖规则，并在推送前运行 `sh scripts/check.sh`。

## 联系方式

有问题、想法，或想接手[寻求帮助](#寻求帮助)列表里的某一项？开一个 issue，或通过 **[linktr.ee/zedperf](https://linktr.ee/zedperf)** 联系我——我在 Instagram 上最活跃。

## 安全与法律

- **不分发任何大疆固件或库** —— 每次安装都基于用户自己眼镜上的文件进行。
- **设计上可还原** —— 始终存在恢复到原厂的路径，而 DJI Assistant 始终是最终兜底方案。
- **不在范围内** —— 破解签名固件、修改无线模块、改变射频行为。

[SAFETY.md](docs/SAFETY.md) 里有防变砖规则和范围边界。

## 致谢

OpenG3 的 loader、各个 mod、Studio、投屏、主题、警告过滤、USB-C 电脑模式和开机持久化均为原创工作。它建立在社区公开研究之上：**knpuma**（LiveView 分享会话协议）、**EVilm1**（内置 OSD 主题所参照重绘的自定义 OSD 设计）和 **toolya**（仅会话生效的 SELinux 切换）——完整署名见 [NOTICE](NOTICE)。

## 许可证

**AGPL-3.0-or-later** —— 见 [LICENSE](LICENSE)。主动选择强 copyleft：任何分发或以网络方式提供的衍生作品，都必须以相同许可证保持开源。

<br>

<div align="center">
<img src="assets/icons/openg3.png" width="52" alt="OpenG3"><br>
<sub>由 OpenG3 贡献者为 FPV 飞手打造。</sub>
</div>