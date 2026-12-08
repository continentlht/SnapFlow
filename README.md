# SnapFlow · 瞬流截图（原生 Rust 版）

Windows 轻量截图 / 标注 / OCR / 翻译 / 贴图 / 录屏工具，**Rust + Win32 原生实现**，不依赖 Python、Qt、Electron 或 ffmpeg。

## 体积与内存

| 指标 | 实测 |
| --- | --- |
| EXE | 约 **1.4 MB** 单文件 |
| 空闲内存 | 约 **11–12 MB** 工作集 |
| 1080p/2K 编辑 | 随图片分辨率增长（图像缓冲为主） |
| 依赖 | 无额外运行时；Windows 10/11 x64 |

> 截图编辑必须把像素放进内存：1920×1080 RGBA 单帧约 8.3MB，因此“全程 10MB”在编辑大图时物理上不可能。本项目的目标是**空闲 ≤12MB、EXE 尽量小、编辑内存随分辨率增长**。编辑图片限制最长边 2560、最高 1440。

## 功能

- **区域截图**（冻结屏幕框选）、**全屏截图**、**鼠标下窗口截图**
- **即时标注**：画笔、荧光笔、矩形、椭圆、箭头、文字、马赛克、裁剪；撤销/重做；颜色、线宽
- **✓ 复制**：结果复制到剪贴板，同时保存 PNG 到数据目录，然后关闭编辑器
- **贴图**：标注结果置顶到屏幕，可拖动、滚轮缩放、右键复制/重置/关闭
- **OCR**：Windows 内置离线 OCR（中文/英文），结果可复制、翻译
- **翻译**：MyMemory 免费接口，中英自动方向；结果窗口可复制
- **图上翻译（译图）**：识别图中文字 → 逐行翻译 → 把译文直接绘制回原位置，生成一张“译文图片”，可继续标注/复制/贴图
- **录屏**：区域 H.264 MP4 + WASAPI 系统声音（可选麦克风），悬浮条停止；停止后用系统播放器打开
- **托盘常驻**、单实例、全局热键、设置窗口、打开数据目录

## 默认快捷键

| 功能 | 快捷键 |
| --- | --- |
| 区域截图 | Ctrl+Alt+S |
| 全屏截图 | Ctrl+Alt+F |
| 窗口截图 | Ctrl+Alt+W |
| 区域录屏 | Ctrl+Alt+R（录制中再按停止） |

快捷键可在“设置”里修改，保存后立即重新注册。

## 直接运行

构建脚本会把 EXE 输出到 dist/SnapFlow.exe，双击即可运行。程序常驻托盘，双击托盘图标打开设置，右键托盘图标打开菜单。

## 从源码构建

前置：Rust stable（MSVC target）+ Visual Studio Build Tools（C++ 生成工具）+ Windows SDK。

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

或手动：

```powershell
cargo build --release --manifest-path native/Cargo.toml
copy native\target\release\snapflow.exe dist\SnapFlow.exe
```

## 数据目录

默认 %APPDATA%\SnapFlow：

```
SnapFlow/
  config.json     设置
  captures/       截图 PNG
  recordings/     录像 MP4
```

可用环境变量 SNAPFLOW_HOME 指定其它目录。

## 怎么打开设置

三种方式任选：

1. **双击托盘图标**（推荐）；
2. 右键托盘图标 → “设置…”；
3. 双击 打开设置.bat（等价于运行 SnapFlow.exe --settings；程序已在运行时会把设置窗口唤到前台）。

设置内容：4 个全局快捷键、录音来源（不录音 / 系统声音 / 麦克风 / 两者）、帧率、倒计时、打开数据目录。

> 如果看不到托盘图标，点击任务栏右下角“^”展开隐藏图标，把 SnapFlow 拖到常驻区。

## 已知限制

- 编辑图片最长边 2560、最高 1440，超出等比缩小（符合“只支持到 1080p/2K”的约定）。
- 录屏停止后用系统默认播放器打开；应用内暂未提供裁剪/预览 UI。
- 录屏倒计时配置项暂未生效。
- 系统声音为 WASAPI loopback，扬声器无声时录到静音；麦克风路径未听感验证。
- 翻译需联网；程序使用内置 rustls，不依赖系统 schannel。
- OCR 依赖 Windows 语言包。
- “译图”按 OCR 行逐行请求翻译，行数多时会较慢；MyMemory 免费额度有限，失败的行会保留原文，不会中断整张图。
- “译图”用采样背景色覆盖原文后再绘制译文；极端复杂背景/艺术字可能遮盖不完美。

## 代码结构

```
native/src/main.rs        入口、托盘、热键、流程编排
native/src/config.rs      JSON 配置
native/src/types.rs       ImageBuf / Rect
native/src/win_util.rs    GDI 截图、剪贴板、窗口工具
native/src/overlay.rs     冻结屏幕框选
native/src/editor.rs      标注编辑器
native/src/pin.rs         贴图置顶窗口
native/src/ocr.rs         Windows.Media.Ocr
native/src/translate.rs   MyMemory（rustls）
native/src/net.rs         最小 HTTPS 客户端
native/src/record.rs      Media Foundation + WASAPI 录屏
native/src/record_bar.rs  录制悬浮条
native/src/settings.rs    设置窗口
native/src/text_window.rs OCR/翻译结果窗口
```

早期 Python/PySide6 原型为功能参考，未包含在本源码仓库中。

## 许可

MIT License。
