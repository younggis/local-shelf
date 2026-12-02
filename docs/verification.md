# 验证记录

记录实际执行过的命令、环境与结果。未经实机验证的项目单独列在最后。

- 日期：2026-12-01
- 机器：Windows 11 家庭版中文版，版本 10.0.26300，x64，CPU 4 核以上，SSD，普通用户（非管理员）
- 工具链：Rust 1.100.0（x86_64-pc-windows-msvc，rustup 固定）、Node 26.13.0、pnpm 10.33.0、WebView2 Runtime 158.0.4370.45、Visual Studio Build Tools 17.14（MSVC 14.44 + Windows SDK 10.0.26100）
- 素材：`scripts/make-fixtures.py` 生成的合成夹具（DOCX/XLSX/PPTX/扫描 PDF/中文 PNG/GB18030 文本/重复内容/同名不同内容/空文件/损坏 DOCX/未知格式）

## 1. 静态检查

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（0 warning） |
| `pnpm run typecheck`（apps/desktop） | 通过 |
| `pnpm run build`（apps/desktop） | 通过，产物 `dist/`（JS 120 KB / CSS 11 KB） |

## 2. 自动化测试

`cargo test --workspace`：**124 个测试全部通过**（0 失败、0 忽略）。

| 测试集 | 数量 | 覆盖内容 |
| --- | --- | --- |
| search-core 单元测试 | 45 | 中文分词/trigram/数字归一化/FTS 转义、路径键、调度补做、游标排序、规则发现、迁移与 FTS 自检、向量编解码/校验/RRF、设置兼容性 |
| search-core 集成 `pipeline` | 13 | 发现→登记→扫描→入队→解析→搜索→打开；覆盖/移动/删除/取消/停用来源/失败遍历/扩展前缀根 |
| search-core 集成 `semantic` | 8 | 混合检索补齐关键词未命中、无向量时降级、维度不一致拒绝、引用校验、无证据回答、停用来源隔离、取消、覆盖率 |
| extract-worker 单元测试 | 31 | 编码回退、CSV 引号、DOCX 表格、PPTX 幻灯片、XLSX 数字、分块、格式识别、CTC 解码、阅读顺序 |
| extract-worker `pdf_native` | 5 | 真实 PDFium 载入、页面文本、扫描页标记、损坏 PDF、引擎就绪 |
| extract-worker `pdf_unavailable` | 2 | 缺少 PDFium 时返回 `pdf_unavailable`，不 panic |
| extract-worker `ocr_native` | 4 | 真实 PP-OCRv4 识别中文截图、扫描 PDF 逐页 OCR、小图跳过、无模型时返回 `ocr_unavailable` |
| platform-win 单元测试 | 1 | 客户端名称分类（企业微信/微信/WPS/QQ） |
| platform-win `windows_paths` | 3 | 260+ 长路径、硬链接共享内容、跨目录重复内容 |
| platform-win `cloud_placeholder` | 1 | 离线属性占位只登记元数据、补水后（大小/时间不变）重新解析 |
| model-client 单元测试 | 9 | 维度/非有限值/零范数校验、Mock 嵌入确定性、余弦边界、Mock 引用行为、Profile 标签、OpenAI 兼容 profile 与批次上限 |

### 真实 Windows 端到端冒烟

```
cargo run -p platform-win --example smoke -- --root tests/fixtures/generated/home --data target/smoke-data --query 报价单
```

实际输出（节选）：

```
known folders: 桌面/文档/下载/图片/OneDrive 全部解析成功
installed apps: ["office", "qq", "wechat", "wecom"]
discovered sources: 6（含真实企业微信缓存 WXWork\1688856942862273\Cache\File）
rule reports: 6 matched / 13 total
sqlite 3.53.2 fts5=true trigram=true wal=true
scan #1 state=Completed processed=18 discovered=18 errors=0 complete=true queued=17 in 9 ms
engine: pdf_ready=true ocr_ready=true
extraction: extracted=14 failed=0
query "报价单": 9 hits
  报价单截图.png   kinds=[FileName, Ocr]  片段：报价单 含税总价12,000元 报价日期2026-11-30
  报价单.xlsx     kinds=[FileName]
  飞书报价单.pdf  kinds=[FileName, Ocr]  片段：报价单 客户：示例科技有限公司 含税总价：12,000元 …
  本地搜索验收-报价单.docx kinds=[Body, FileName] 片段含表格单元格
  合同-GB18030.txt kinds=[Body]（GB18030 解码成功）
SMOKE OK
```

这覆盖了核心验收场景的前半段：三类来源（微信目录的 Excel、下载目录的飞书 PDF、图片目录的截图）都能被同一条查询找回，并带有可回指定位。

### 安装版实机验收（当前用户，非管理员）

| 步骤 | 操作 | 实测结果 |
| --- | --- | --- |
| 全新安装 | `本地资料搜索_0.1.0_x64-setup.exe /S` | 退出码 0；安装到 `%LOCALAPPDATA%\本地资料搜索`，无 UAC |
| 资源打包 | 检查安装目录 | `extract-worker.exe`、`native\pdfium.dll`、`ocr\{det,rec}.onnx,keys.txt`、`source-rules\source-rules.json` 全部就位 |
| 首次扫描 | 启动程序 | 自动发现 6 个来源；**首批可搜文件名 4.4 秒**；29,665 个文件元数据 **52.6 秒**完成，0 错误 |
| 增量扫描 | 计划触发 Daily | 29,668 个文件、42 秒完成，新增 15,686 |
| 中文正文搜索 | 搜索页输入「报价单」 | 2 条结果、9 ms；`acceptance-smoke.txt` 命中「正文」，片段高亮「报价单」 |
| 打开原件 | 结果行「打开」按钮（UI Automation 触发） | ShellExecuteW 打开 Notepad，标题 `acceptance-smoke.txt - Notepad` |
| 关闭窗口 | 窗口关闭按钮 | 窗口隐藏、进程存活（托盘） |
| 单实例 | 再次运行 exe | 恢复已有窗口，进程数仍为 1 |
| 升级安装 | 覆盖安装新构建 | 退出码 0；程序被替换；索引数据保留 |
| 卸载 | `uninstall.exe /S` | 安装目录与卸载项删除；HKCU Run 自启项被清除；索引数据目录保留 |

### M4 语义检索与问答（Mock Provider 实机验证）

本机未安装 Ollama，因此用环境变量 `LOCAL_SEARCH_MODEL_MOCK=1` 启用确定性 Provider，在**已安装的应用**里走完整 UI 链路（该钩子只认环境变量，不是界面开关）：

| 步骤 | 操作 | 实测结果 |
| --- | --- | --- |
| 建立向量索引 | 模型页「建立向量索引」 | 写入 **1,842 个片段**、剩余 0；页面显示「语义覆盖 1,842 / 1,842（完整）」 |
| 混合检索 | 搜索页切到「混合」后搜「报价单」 | **60 条结果、43 ms**，无「未启用语义检索」提示；关键词结果与语义结果融合后同页去重 |
| 问答 | 提问「报价单的含税总价是多少」 | 回答带 `[E1]` 引用、provider=mock、42 ms、6 条证据；证据表显示编号/文件/路径/片段与「打开」按钮 |
| 引用渲染 | 观察答案 | `[E1]` 渲染为行内标签，未标注引用的回答显示黄色提示 |
| 取消 | 提问后点击「取消」 | 界面立即停止等待并丢弃迟到结果；后端置取消标志并在应答返回时报告取消（非流式请求本身无法中断） |

过程中发现并修复：`search_documents` 命令原先直接调用关键词检索，导致界面选择「混合」仍提示语义不可用；改为按设置构造 Embedder 后调用 `search_with_embedder`。

扫描吞吐优化记录：首版对每个文件 `CreateFileW` 取卷/文件 ID，29k 文件耗时约 8 分钟；改为使用目录枚举自带元数据、仅在解析时按需取文件标识后，29.6k 文件 52.6 秒完成。随后发现逐文件 `LIKE 'extract:{id}:%'` 取消旧任务的语句让任务表扫描变成 O(n²)：5 万文件基准耗时 **301 秒**；移除该热路径（旧任务由 `observedVersion` 校验丢弃）后，同样 5 万文件 **8.1 秒**完成元数据索引、0 错误、首个目标文件 2 ms 命中。

### 真实 OpenAI 兼容端点（DashScope 兼容模式）

本机没有 Ollama，但有可用的 DashScope 兼容端点（`text-embedding-v4` + `qwen3.6-flash`），因此真实模型链路已实测，不再只依赖 Mock：

| 步骤 | 命令 / 操作 | 结果 |
| --- | --- | --- |
| 嵌入连通性 | `cargo run -p model-client --example probe` | `openai/text-embedding-v4@1024d`，返回 1024 维 |
| 对话连通性 | 同上 | `openai/qwen3.6-flash`，回复 `OK` |
| 应用内「测试连接」 | 安装版模型页 | 「openai 可用：嵌入与对话均通过（检测维度 1024 / 配置 1024）」 |
| 向量写入 | 「建立向量索引」（`LOCAL_SEARCH_EMBED_MAX_BATCHES=4` 限流） | `已写入 40 个片段`，profile `openai/text-embedding-v4@1024d` |
| 真实问答 | 提问「皮克豆平台的退款规则是什么？」 | `openai/qwen3.6-flash · 12.3 s · 6 条证据`，回答引用证据并指出文档仍为「发布前待补充」草案 |
| 无证据问答 | 提问「腾讯电子签的个人借条里有哪些关键信息？」 | 明确回答未找到相关内容，未编造 |
| 混合检索 | 搜索页「混合」搜「退款规则」 | 5 条结果、447 ms（含查询向量的一次真实嵌入调用） |

配置方式：模型页选择「OpenAI 兼容」，填写 Base URL（含版本段，例如
`https://dashscope.aliyuncs.com/compatible-mode/v1`）、API Key 与模型名；也可以用环境变量覆盖设置（
`MODEL_OPENAI_BASE_URL`、`MODEL_OPENAI_API_KEY`、`MODEL_EMBEDDING_MODEL`、`MODEL_OPENAI_MODEL`），环境变量优先。

实测发现并修复：DashScope 的 `text-embedding-v4` 单次最多 10 条输入，固定 16 条批次会被拒绝（`batch size is invalid`）；`Embedder` 增加 `batch_size()`，OpenAI 兼容实现返回 10，其余保持 16。`LOCAL_SEARCH_EMBED_MAX_BATCHES` 仅用于验证时限流，不是界面开关。

成本提示：全量语料（本机 18.8 万片段）走远程嵌入会产生较多调用；默认 `drain` 以 180 秒为上限分批写入，可随时取消。

### 真实客户端目录验证（本机已安装微信 / QQ / 企业微信）

本机微信数据位于迁移盘 `D:\WeChat`，QQ 为 NT 版本。修复规则字段映射（`RootSpec` 变体字段未按 camelCase 解析，导致迁移盘只探测一层）后，发现来源从 6 个增加到 **11 个**：

| 来源 | 路径 | 置信度 |
| --- | --- | --- |
| 微信 3.x 文件（迁移盘） | `D:\WeChat\WeChat Files\wxid_6049430440012\FileStorage\File` | 已验证 |
| 微信 4.x 文件（迁移盘） | `D:\WeChat\xwechat_files\wxid_191j19wphlyn12_b174\msg\file` | 已验证 |
| 微信 4.x 文件（迁移盘） | `D:\WeChat\xwechat_files\wxid_6049430440012_a8e6\msg\file` | 已验证 |
| QQ NT 接收文件 | `Documents\Tencent Files\1490608978\nt_qq\nt_data\File` | 已验证 |
| QQ NT 聊天图片 | `…\nt_qq\nt_data\Pic` | 已验证 |
| 企业微信文件 | `Documents\WXWork\1688856942862273\Cache\File` | 候选 |

QQ NT 9.x 的实际布局是 `<账号>\nt_qq\nt_data\File`（收文件为 .jpg 等）与 `nt_data\Pic`（png/jpg 原图），并非规划书矩阵里的 `FileRecv`；已按实机布局新增两条已验证规则，旧 `FileRecv` 规则保留为候选。微信 3.x 的 `FileStorage\Image` 实测全部为 `.dat`，规则只登记元数据。

实机操作与结果：

| 步骤 | 结果 |
| --- | --- |
| 启动后来源页 | 11 个来源全部列出，微信/QQ 来源带「已验证」标记与账户后缀 |
| 立即更新 | 44,935 个文件（新增 15,267）在 **14 秒**内完成，0 错误 |
| 搜索「腾讯电子签」 | 2 条结果、2 ms；命中真实微信 4.x 附件 `D:\WeChat\xwechat_files\…\【腾讯电子签】个人借条.pdf`，来源标签显示「微信 4.x 文件（迁移盘）」，状态「正文待提取」 |

### 检索延迟基准（真实索引副本）

```
python - (copy index.db*)  ->  target/bench-db
cargo run -p search-core --example search_bench -- --db target/bench-db/index.db --runs 12
```

语料：44,935 个文件、115,481 个片段；10 条中英文混合查询 × 12 次，热缓存：

| 查询 | 命中 | p50 | p95 |
| --- | --- | --- | --- |
| 报价单 | 6 | 8.6 ms | 9.0 ms |
| 合同 | 73 | 28.9 ms | 29.8 ms |
| 会议纪要 | 222 | 18.1 ms | 18.7 ms |
| 5G | 280 | 17.1 ms | 17.6 ms |
| 项目 | 126 | 15.7 ms | 16.2 ms |
| 腾讯电子签 | 2 | 0.28 ms | 0.36 ms |
| **总体 n=120** | | **16.6 ms** | **29.3 ms**（p99 30.8 ms） |

调优过程：把 `chunks→file_paths` 的二次 `IN (...)` 查询改为单条 JOIN（46 个 id 的查询原来要 40 ms，因为规划器退化成路径表扫描）；候选上限 800/1200 降为 300；对原始命中数超过 4,000 的歧义查询（如 `5G`）跳过 BM25 排序、改为流式取前 N 条（加 `ORDER BY` 反而会先排序整个命中集，实测从 970 ms 降到 17 ms）。规划书目标是 20 万片段 P95 ≤350 ms，当前 11.5 万片段 p95 29 ms，余量充足。

### 聊天记录导入（A 阶段，无自动解密）

范围：程序不自解密微信/QQ 的加密库，只读取用户放进导出目录的文件；首次启动弹窗征得同意。

| 项 | 结果 |
| --- | --- |
| 首启弹窗 | 「是否导入聊天记录？」→「导入聊天记录 / 暂不导入」；选择后写入设置，可在「聊天记录」页重新开启 |
| 导出目录 | 默认 `<数据目录>\chat-export`，可另选 |
| 支持格式 | QQ 消息管理器 `.txt`、企业微信/通用文本、解密 `.db` 副本（按表名/列名启发式识别）、`.jsonl` |
| UI 实测 | 放入 2 个样例文件（QQ txt + 解密 SQLite）→「立即导入」返回「导入 2 个文件、4 条消息；跳过 0，失败 0」 |
| 搜索实测 | 搜「报价单」→ 1 条、6 ms，显示平台 qq、发送人「张三」、片段与「定位导出文件」 |
| 单元/集成测试 | `crates/search-core/tests/chat.rs`：文本与解密库导入、会话过滤、jsonl 往返、重复导入跳过、移除来源清空索引 |
| 自动导入 | 启用后每次「立即更新」在扫描结束、正文解析开始之前自动导入：日志 `chat import finished imported=2 messages=4`，无需再点按钮 |

未包含：自动从内存取密钥解密微信 4.x / QQNT 9.9（属研究项 B，二进制为静态 SQLCipher，需按版本定位 KDF，见对话记录）。微信聊天正文目前只能通过第三方工具产出的解密副本进入本流程。

### 整机默认扫描实测（C/D/E/F/G）

默认开启「自动扫描所有固定磁盘」后，启动即登记 5 个整盘来源，手动触发一次扫描：

```
scan #5 manual completed processed=198,865 discovered=128,042 errors=4 in 181 s
索引文件：44,943 → 172,985（+128,042）
索引库：2.26 GB → 2.74 GB（元数据 + 名称索引，正文解析随后在后台进行）
扩展名：png 74,423 · jpg 25,791 · md 18,385 · html 12,017 · gif 10,247 · txt 4,149 · csv 2,575 …
```

4 个错误均为权限受限目录（如 `System Volume Information`），按「部分完成」记录，不会误删文件。

### 整盘来源（单盘）实测

新增「整盘」来源类型：只登记白名单内的文档与图片，其余文件不建行；图片 OCR 可按来源开关，整盘默认关闭。

隔离测试库对 D 盘实跑（`--volume --metadata-only --keep-data`）：

```
scan #1 state=Completed processed=45630 discovered=45630 errors=0 complete=true queued=23622 in 54763 ms
query "xlsx": 300 hits (16 ms)
文件 45,630（jpg 16,687 / md 15,757 / png 4,439 / txt 2,620 / xlsx 2,211 / docx 1,116 / pdf 576）
状态 metadata_only 22,008（全部为图片，未 OCR）· pending_extract 23,622（文档）
索引库（纯元数据）96.6 MB
```

与原始遍历统计（50,252 个文档+图片）的差额 4,622 正好是 `Program Files` 下的文件——新增排除规则生效。排除目录包括 `Windows`、`WinSxS`、`AppData`、`Program Files*`、`ProgramData`、`Recovery`、`PerfLogs`、`node_modules`、`.git`、包缓存等。

单元/集成覆盖：`volume_source_keeps_only_documents_and_images`（exe/log 不建行、图片 `metadata_only`、只有文本入队）与 `volume_source_with_ocr_sends_images_to_the_queue`（开启 OCR 后图片状态为 `pending_extract` 并入队）。

### 索引库位置迁移

`move_index_dir` 用 `VACUUM INTO` 生成一致性快照，再把新路径写入默认目录的 `location.json`，重启后生效。实测：

```
moved to E:\LocalSearchData\index.db (2310.3 MB); pointer written
INFO localsearch_desktop_lib: starting local search data_dir=E:\LocalSearchData
```

确认 `get_data_dir` 与启动日志都指向新位置后已回退到默认目录并删除副本；界面入口在「更新与索引 → 索引库位置」。

### 5 万文件元数据基准（固定目录夹具）

```
python scripts/make-bench.py --root target/bench-fixture --files 50000
cargo run -p platform-win --example smoke -- --root target/bench-fixture --data target/bench-data --query doc-049999 --metadata-only
```

```
scan #1 state=Completed processed=50000 discovered=50000 errors=0 complete=true queued=50000 in 8124 ms
query "doc-049999": 1 hits (2 ms, scanned_rows=1)
SMOKE OK
```

同时修复：来源以 `\\?\` 扩展路径登记时，root_key 带前缀而遍历路径是清理后的显示路径，导致包含判断失败、全部文件被误判为缺失并软删除。现在来源键与路径键统一用 `key_for_display`，并有回归测试（`extended_prefix_source_root_still_links_files`）。

### 路径边界实机验证

| 场景 | 结果 |
| --- | --- |
| 260+ 长路径 | 深层目录 > 300 字符的文件被索引、可按名称搜索、`openable_path` 能解析并确认存在 |
| 硬链接 | 同一内容两个路径都出现在结果中，共享同一个 `content_id`（正文只存一次） |
| 跨目录重复内容 | 两个目录中的相同字节只生成一条 `contents` 记录 |
| 云盘占位（属性级） | 对文件设置 `FILE_ATTRIBUTE_OFFLINE` 后：状态为 `metadata_only`、无 `content_id`、0 个片段，文件名仍可搜；清除属性后即使大小与修改时间不变也会重新解析。真实 OneDrive 在线占位未验证 |

解析侧吞吐：常驻 worker + 2 条并行通道后，OCR 密集队列从 1.3 个/秒提升到 7.6 个/秒；短边 < 48px 的图标/头像跳过识别，只索引文件名。

### OCR 精度实测

- 中文截图（1000×420，黑体 96px）：`报价单` 置信度 1.000，`含税总价12,000元` 0.982，`报价日期2026-11-30` 0.999。
- 扫描版 PDF（A4 150dpi 渲染）：识别出标题、客户、金额、交付周期，页码定位 `page=1`。
- 关键修复：DB 检测输出收缩文字核，必须 unclip（`area × 1.6 / perimeter`）才能覆盖完整字形；未 unclip 时首字被裁成「服价单」。

## 3. Windows CI

仓库 `younggis/local-shelf` 的 `.github/workflows/windows.yml` 在 `windows-latest` 上跑完整流水线，最近的成功运行：

- 含 OpenAI 兼容 Provider 与 119 项测试：<https://github.com/younggis/local-shelf/actions/runs/46702374473>（head `b9c7aa2`，结论 **success**）
- 同代码基线的另一次成功运行：<https://github.com/younggis/local-shelf/actions/runs/46689399513>（head `bdb27a1`）
- 步骤全部通过：Rust 1.100.0 安装 → pnpm/Node → Python 夹具 → 原生资源（PDFium + OCR 模型，带缓存）→ 构建 sidecar → `cargo fmt --check` → `cargo clippy -D warnings` → `cargo test --workspace`（124 项）→ `--example smoke` 端到端 → 前端 `vue-tsc` → NSIS 打包（缓存打包器 + 3 次重试）→ 记录哈希 → 上传安装包产物。

期间修复的 CI 问题：

1. 模型/PDFium 下载偶发失败 → `curl --retry` + `actions/cache` 缓存 `resources/native|ocr`。
2. clippy 先于 sidecar 构建 → `tauri-build` 校验 `externalBin` 失败；改为先构建 sidecar。
3. 提交前未跑 `cargo fmt` → 格式检查失败；已在本地流程中固定 `cargo fmt --all`。
4. NSIS 打包器下载偶发超时（同一流水线一次成功一次失败）→ 缓存 `~/AppData/Local/tauri/NSIS` 并把打包包在 3 次重试里。

## 4. 原生依赖

| 项 | 结果 |
| --- | --- |
| FTS5 | 运行时 `CREATE VIRTUAL TABLE … fts5` 成功；SQLite 3.53.2（bundled） |
| trigram | 运行时创建成功，三字中文子串命中 |
| PDFium | `chromium/8193`，SHA-256 校验后从 `resources/native` 加载；真实 PDF 文本抽取通过 |
| ONNX Runtime | ort 2.0.0-rc.15，静态链接；PP-OCRv4 det/rec 模型加载成功 |
| NSIS | `pnpm tauri build --bundles nsis` 产出安装包（见 `docs/release-notes.md`） |

## 5. 未验证 / 待实机确认

1. **其余客户端规则**：百度网盘、阿里云盘、夸克等客户端本机未安装，相关规则仍为候选；企业微信只验证了缓存目录存在与附件被索引，未逐类核对可读附件；微信 4.x `msg\attach` 的内容形态未逐版本核对。
2. **托盘菜单项与定时触发**：「关闭窗口留在托盘」「再次启动恢复窗口」已实测；托盘右键菜单的「立即更新 / 完全退出」、登录自启后的后台启动、23:00 定时与关机补做需要人工点击/等待一个完整日程，尚未逐项记录。补做判定逻辑有单元测试。
3. **云盘占位**：已用 `FILE_ATTRIBUTE_OFFLINE` 做属性级验证（不读正文、补水后重新解析）；真实 OneDrive 在线占位与 `CfGetPlaceholderState` 细粒度状态未实测。
4. **拒绝访问目录**：代码路径会标记 `partial` 且不删除，但未在实机用 ACL 拒读目录逐项验证（需改权限，风险较高，留待受控测试账户）。
5. **Windows CI**：`.github/workflows/windows.yml` 已写入并随仓库推送，但尚未确认首次运行结果。
6. **模型与问答**：DashScope 兼容端点（`text-embedding-v4` + `qwen3.6-flash`）已实测嵌入、对话、向量写入、混合检索与带引用问答；本机未安装 Ollama，其分支未实测。远程服务全量嵌入会持续调用付费接口，本机只做了限流子集（40 片段）；rerank（`gte-rerank-v2`）未接入。
7. **全文查询延迟**：5 万文件元数据索引实测 8.1 秒，但「20 万片段、热缓存 P95 ≤ 350 ms」的检索基准确认未在 5 万文件全文场景压测（当前真实数据 1,842 片段、查询 2–9 ms）。
8. **照片类图片 OCR**：全盘首次索引时大量照片进入 OCR 队列，实测约 7.6 个/秒；未做「跳过明显非文字图片」的优化。
