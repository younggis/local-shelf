# 发布说明 · 0.1.0

- 构建日期：2026-12-01
- 目标平台：Windows 11 x64（Windows 10 1809+ / WebView2 已内置的系统同样适用）
- 安装模式：当前用户（`%LOCALAPPDATA%\本地资料搜索`），无需管理员权限
- 签名状态：**未签名**。首次运行可能出现 SmartScreen 提示；发布到组织内时应配置代码签名。

## 安装包

| 项 | 值 |
| --- | --- |
| 文件 | `本地资料搜索_0.1.0_x64-setup.exe` |
| 大小 | 34,860,493 字节（33.25 MiB） |
| SHA-256 | `156726B43FF521F21ED311EC57B6AC827728119E6851A505F6954D9F836EF263` |

安装包内含：桌面程序、`extract-worker.exe`（独立解析进程）、`native/pdfium.dll`、`ocr/det.onnx` + `ocr/rec.onnx` + `ocr/keys.txt`、只读来源规则。

## 本版能力

- 自动来源发现（已知文件夹、应用目录签名、微信/QQ 迁移盘、真实客户端目录），首次扫描与增量更新。
- 中文全文与图片 OCR；DOCX/PPTX/XLSX/PDF/CSV/TXT 解析；扫描版 PDF 按页 OCR；离线 OCR 模型随包分发。
- 可选语义检索与带引用问答：支持本机 Ollama 或任意 OpenAI 兼容服务（含 DashScope 兼容模式），可在模型页切换；默认关闭，失败回退关键词搜索；引用只能来自本次发送的证据；支持协作式取消。
- 远程服务按提供方自动调整批次（DashScope 嵌入上限 10 条/次），环境变量可覆盖地址、Key 与模型名。
- 每日/空闲/手动更新、托盘常驻、单实例、登录自启、云盘占位不下载。
- CI（GitHub Actions `windows`）覆盖格式化、clippy、114 项测试、端到端冒烟、前端类型检查与 NSIS 打包。

## 安装 / 升级 / 卸载（已实测）

| 场景 | 操作 | 结果 |
| --- | --- | --- |
| 全新安装 | 静默运行安装包（等价于双击向导） | 退出码 0；安装到当前用户目录；无 UAC 提权 |
| 启动 | 运行 `localsearch-desktop.exe` | 首次启动自动发现 6 个来源并开始扫描；约 4.4 秒出现首批可搜文件名 |
| 关闭窗口 | 点击窗口关闭按钮 | 进程保留在托盘，窗口隐藏（`keepInTray` 默认开启） |
| 再次启动 | 再次运行 exe | 单实例生效：恢复已有窗口，不产生第二个进程 |
| 升级安装 | 在已安装版本上再次静默运行新安装包 | 退出码 0，程序文件被替换，用户数据目录保留 |
| 卸载 | 运行安装目录 `uninstall.exe /S` | 安装目录删除；卸载注册项删除；**登录自启项被清除**；`%LOCALAPPDATA%\com.knowledgebase.localsearch` 索引数据保留 |
| 索引清理 | 应用内「清空索引」 | 只删除本应用数据库内容，源文件不受影响 |

索引数据在卸载后保留，是刻意选择：便于覆盖安装/降级后继续使用。需要彻底清理时，删除该数据目录即可。

## 已知限制

- 未签名；SmartScreen 可能提示。
- 应用目录规则（微信 3.x/4.x、QQ/TIM、企业微信）标记为「候选」，需在真实客户端版本上复核。
- OCR 对旋转、低分辨率、复杂背景图片会出错；照片类图片也会进入 OCR 队列（短边 < 48px 的图标跳过），首次全盘索引可能持续较长时间。
- 语义检索与问答默认关闭；本机未安装 Ollama，真实模型链路未实测，Mock Provider 已覆盖完整 UI 流程（见 `docs/verification.md`）。
- 托盘「完全退出」与 23:00 定时补做需 GUI 交互，已由单元测试覆盖判定逻辑，实机逐项记录见 `docs/verification.md`。

## 可复现构建

```powershell
powershell -NoProfile -File scripts/fetch-native.ps1
python scripts/make-fixtures.py
powershell -NoProfile -File scripts/build-release.ps1
```

构建脚本会打印安装包路径、大小与 SHA-256；原生依赖在下载后校验哈希，不匹配即失败。
