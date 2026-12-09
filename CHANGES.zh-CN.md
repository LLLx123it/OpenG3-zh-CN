# 相对上游的改动说明（中文版）

本仓库基于 [LeZed97/OpenG3](https://github.com/LeZed97/OpenG3)（AGPL-3.0）修改，主要做了
**界面中文化**和若干桌面端增强。上游文件全部保留，未删除任何上游文件。

改动集中在 16 个源文件，另有新增的中文字体、中文 README 与本说明。

---

## 1. 界面中文化

### 桌面端（Rust / egui）

- `desktop/openg3-core/src/{ui,mirror,mods,overlay_stream,sim,studio,update}.rs`、
  `desktop/openg3/src/{main,install,theme}.rs`、`desktop/openg3-bridge/src/main.rs`：
  界面文案、按钮、状态提示、日志说明整体译为中文。
- `desktop/openg3-core/src/ui.rs`：egui 自带字体不含中日韩字形，新增运行时加载系统字体
  （`C:/Windows/Fonts/msyh.ttc` 等），找不到时回落到内置字体，保证不出现方框字。
- `desktop/openg3/src/theme.rs`、`desktop/openg3-core/src/studio.rs`：主题/影棚页
  的中文标签同步调整。

### 眼镜端（C / `.so` 模块）

- `goggles/mods/control/mod.c`：Mods 菜单（状态、相册、图传、设置、更多）全部中文。
  中文必须走 `EwNewString(const uint16_t*)` 通道，手写 UTF-8 → UTF-16 解码后调用；
  `EwNewStringUtf8` 会得到空串，`EwNewStringAnsi` 会乱码，二者都不可用。
- `goggles/build.sh`：`mod_control.so` 的编译优化级别从 `-O2` 改为 `-O1`
  （`-O2` 会丢掉字符串常量表，菜单变空），并加了注释说明原因。
- `goggles/mods/theme/mod.c`：字体"补字"机制。DJI 原厂字体缺 壁/纸 两字，
  为此生成一个只有 U+58C1、U+7EB8 两个字形的最小字体
  `assets/fonts/OpenG3CJK.ttf`（1,284 字节），运行时按需挂接，其余字形继续用原厂字体。
  （曾尝试一次性补齐 55 个汉字，会导致字形被压成竖条，已废弃。）

## 2. 桌面 App 内的壁纸浏览与管理

- `desktop/openg3-core/src/ui.rs`：外观页「壁纸」下方新增缩略图区，
  132×74 缩略图按窗口宽度自动分块换行，当前项描边 + 对勾；
  每块右键菜单：用它当壁纸 / 重命名… / 删除…。
- `desktop/openg3/src/install.rs`：新增
  `read_sd_wallpapers` / `read_sd_selection` / `set_sd_wallpaper` /
  `push_sd_wallpaper` / `sync_sd_wallpapers` / `rename_sd_wallpaper` /
  `delete_sd_wallpaper`。重命名与删除会同步处理隐藏目录里的同名副本；
  作用于当前壁纸时会改写或清除选择记录并让设备重载。
- `desktop/openg3/src/main.rs`：重命名/删除对话框（回车确认、删除需二次确认）、
  CLI 子命令 `sd-wallpaper` / `sd-sync`。

## 3. 叠加画面相机小窗闪烁

- `goggles/mods/theme/overlay.c`：实测叠加时相机流为 1280×720、约 120 帧/秒
  （两个传感器各 60 帧交替），导致小窗像被左右拉扯。
  在 `cam_on_buffer()` 里按奇偶跳帧只取偶数帧，处理耗时从 16–29 ms 降到 13 ms。

## 4. 其它

- `README.zh-CN.md`：上游 README 的中文翻译。
- `goggles/build/*.so`：Windows 上用 NDK r27c 交叉编译的产物（按上游 `.gitignore`
  不纳入版本库，需要时用 `goggles/build.sh` 重新生成）。

## 构建提示

- `mod_control.so` 必须用 `-O1`：
  `clang --target=aarch64-linux-android28 -shared -fPIC -O1 -fno-builtin -nostdlib -fuse-ld=lld -Imods/include -Wl,-soname,mod_control.so -o build/mod_control.so mods/control/mod.c`
- 其余模块可用 `-O2`（`openg3_bitmap.so`、`mod_theme.so`）。
- 桌面端：`cd desktop && cargo build --release -p openg3 -p openg3-bridge`
  （`build.rs` 会把 `goggles/build/*` 内嵌进 exe）。

## 许可

改动同样以 **AGPL-3.0** 发布，遵循上游许可证。上游版权归原作者所有，
本仓库仅在其基础上做中文化与功能增强。
