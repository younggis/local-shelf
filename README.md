# 本地资料搜索 · Windows 本地文档搜索

使用当前 Windows 用户权限运行，自动发现可读资料目录，索引文件名、正文与图片文字，双击即可打开原件。没有 API Key、没有模型服务时基础搜索完全可用。

实现依据：[`rust-windows-local-search-plan-v2.md`](./rust-windows-local-search-plan-v2.md)。

## 当前交付状态

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| M0 | Rust/Tauri 工程、FTS5 与 trigram 验证、PDFium 载入、离线中文 OCR 短链路、NSIS 打包 | 已完成，见 `docs/verification.md` |
| M1 | 已知文件夹、注册表应用检测、规则发现、元数据扫描、搜索页打开原件 | 已完成并在本机实跑 |
| M2 | 任务队列、增量复核、删除保护、每日/空闲/手动调度、托盘常驻 | 已完成；托盘与计划触发需安装后人工确认 |
| M3 | DOCX/PPTX/XLSX/PDF/文本/CSV 解析、中文全文、图片 OCR、定位信息 | 已完成 |
| M4 | 语义检索与带引用问答（Ollama / OpenAI 兼容 / Mock），默认关闭并回退全文 | 已完成；DashScope 兼容端点真实实测，Mock 覆盖离线流程 |
| M5 | NSIS 安装包、哈希、升级/卸载、发布说明 | 全部实测，见 `docs/release-notes.md` |

未实机验证的目录规则在来源页标记为「候选」，见 `docs/implementation-notes.md` 的规则状态表。

## 功能

- **自动发现来源**：桌面、文档、下载、图片、OneDrive 同步根（`SHGetKnownFolderPath`，支持重定向），以及按结构签名验证的应用目录（微信 3.x/4.x、QQ/TIM、企业微信）和迁移盘候选。
- **搜索**：文件名、路径、正文、图片 OCR 文字；中文双字词、三字以上子串、数字编号；按来源、格式、修改时间过滤；关键词与语义结果用 RRF 融合；分页游标稳定。
- **整盘索引**：默认把每个固定磁盘加成「整盘」来源，只收文档与图片（系统、程序、包缓存目录自动排除），图片 OCR 按来源开关；索引库可迁移到空间更大的磁盘。
- **聊天记录**：首次启动征求同意后，从导出目录解析 QQ/企微导出文本、解密 `.db` 副本或 `.jsonl`，提供消息级搜索；不自行解密客户端加密库，也不修改客户端数据。
- **解析**：TXT/MD/CSV（UTF-8/UTF-16/GB18030）、DOCX、PPTX、XLSX、PDF（PDFium），扫描版 PDF 与图片用 PP-OCRv4 离线识别。
- **增量**：大小 + 精确修改时间 + 卷/文件 ID 判定变化；覆盖后旧正文撤出、新正文原子替换；完整枚举确认后才删除；权限失败不会误删。
- **调度**：每日定时、空闲、手动三种模式；重复触发合并为一次；错过周期补做一次；关闭窗口留在托盘。
- **隐私**：只读源文件，索引仅保存在本机用户数据目录；云盘在线占位只登记元数据。

## 快速开始（开发）

```powershell
# 1. 原生资源（PDFium + OCR 模型，含 SHA-256 校验）
powershell -NoProfile -File scripts/fetch-native.ps1

# 2. 合成测试素材
python scripts/make-fixtures.py

# 3. 前端依赖 + 开发模式
cd apps/desktop
pnpm install
pnpm tauri dev
```

## 构建安装包

```powershell
powershell -NoProfile -File scripts/build-release.ps1
# 产物：target/release/bundle/nsis/*.exe，脚本会打印 SHA-256
```

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd apps/desktop; pnpm run typecheck; pnpm run build

# 真实 Win32 端到端冒烟（发现 → 扫描 → 解析 → OCR → 搜索 → 打开）
cargo run -p platform-win --example smoke -- --root tests/fixtures/generated/home --data target/smoke-data --query 报价单
```

## 目录结构

```text
apps/desktop/                 Vue 3 界面 + Tauri 2 桌面壳
  src-tauri/src/              窗口、托盘、调度、IPC、解析进程客户端
crates/search-core/           来源规则、扫描编排、SQLite、中文检索、任务与调度
crates/platform-win/          Win32 已知文件夹、注册表、文件元数据、Shell 打开
crates/extract-worker/        DOCX/PPTX/XLSX/PDF/文本解析 + PP-OCRv4 OCR + NDJSON 协议
crates/model-client/          Ollama / OpenAI 兼容 / Mock Provider
resources/source-rules/       随包发布的只读来源规则（JSON）
resources/native/             PDFium（脚本获取，不提交）
resources/ocr/                OCR 模型包（脚本获取，不提交）
scripts/                      原生资源获取、图标、夹具、安装包构建
tests/fixtures/generated/     可复现的合成测试素材（脚本生成）
docs/                         实施记录、验证记录、发布说明
```

## 数据位置

- 索引数据库：`%LOCALAPPDATA%\com.knowledgebase.localsearch\index.db`
- 日志：同目录 `desktop.log`
- 源文件：只读，应用不修改、不移动、不删除

## 已知限制

- 应用目录规则（微信/QQ/企业微信）依据规划书路径矩阵与目录签名，标记为「候选」，需在真实客户端版本上复核后升级。
- 打包版本未签名；安装包哈希见 `docs/release-notes.md`。
- OCR 对旋转、低分辨率图片仍会出错；扫描版 PDF 按页渲染后识别。
- 混合检索与带引用问答的完整链路尚未接入检索服务，当前问答入口会明确提示。
