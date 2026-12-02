# 实施记录

记录关键决策、实测结论与未验证边界。日期：2026-12-01，环境：Windows 11 家庭版中文版（10.0.26300，x64）、Rust 1.100.0（x86_64-pc-windows-msvc）、Node 26.13、pnpm 10.33、WebView2 158.0.4370.45。

## 1. 环境实测（M0）

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| Rust + MSVC 链接 | 通过 | hello world 编译运行成功；`vcvars64.bat`、Windows SDK 10.0.26100 存在 |
| SQLite / FTS5 | 通过（bundled 3.53–3.54） | `Database::self_check()` 运行时探测 FTS5 与 trigram |
| PDFium | 通过 | `chromium/8193` 的 `pdfium.dll`（SHA-256 `C77F05…`）从应用私有目录绑定，真实 PDF 文本抽取成功 |
| 离线 OCR | 通过 | PP-OCRv4 mobile det+rec + `ppocr_keys_v1.txt`，ONNX Runtime 静态链接；截图与扫描版 PDF 均识别出「报价单」 |
| NSIS 打包 | 通过 | `pnpm tauri build --bundles nsis` 产出当前用户安装包，见 `docs/release-notes.md` |

依赖来源与校验和固化在 `scripts/fetch-native.ps1`：下载后校验 SHA-256，不匹配立即失败。

## 2. 中文检索设计

SQLite 的 `unicode61` 会把连续汉字当成一个 token，`报价单` 无法匹配 `报价`。因此索引写入的是**派生 token 流**（原文仍保存在 `chunks.text`）：

- 汉字连续串展开为重叠**二元组**（`报价`、`价单`），三字及以上额外保留整串；
- 拉丁词与数字保留整 token；`12,000` 额外写入 `12000`，因此逗号、连字符不影响编号检索；
- 三字以上汉字查询走独立的 **trigram** 表做精确子串匹配；
- 单字查询只查文件名（BIGRAM 索引没有单字），结果页标注「单字查询只匹配文件名」，不会退化成全库 LIKE；
- 用户输入先按 FTS5 字符串字面量引用并加倍内部引号，`"`、`-`、`(` 等语法字符不能逃逸出表达式。

排序是固定、可回归的：文件名完全匹配 1000 > 前缀 500 > 子串 250 > 文件名 FTS ≤100 > 正文 FTS ≤50，其后按修改时间、路径 ID 稳定排序，游标为 `(score, mtime, path_id)` 的 keyset。

## 3. 路径与来源

- `path_key`：分隔符统一为 `\`、整体小写、去掉末尾分隔符（盘根除外）、保留 `\\?\` 前缀；数据库同时保存原始显示路径，打开文件只用显示路径。
- 显示路径会去掉 `\\?\` 前缀（`paths::clean_display`），长路径仍用原始路径访问。
- 同一文件可属于多个来源（例如 `文档` 与 `微信 4.x` 的账户目录嵌套）。关闭某个来源只移除该来源的归属，若仍有启用来源覆盖该文件，它继续可搜——与规划书 §3.3「同一目录只扫一次、保留通用标签」一致。
- 嵌套根只做一次物理扫描，文件同时链接到所有覆盖它的来源。

### 删除保护

只有同时满足以下条件才把路径标记为失效：

1. 该来源根目录枚举完成（`WalkSummary.complete`）；
2. 扫描未被取消；
3. 该路径在这次扫描中没有被再次看到。

任何目录访问失败都会把相关来源标记为 `partial`，并跳过删除判定。取消扫描同样不删除。

## 4. 提取与 OCR

- 打包版本通过 **独立进程** `extract-worker.exe`（NDJSON，单次请求带硬超时 150 秒）解析文件；进程崩溃不会带走桌面应用。开发环境若找不到 sidecar 则退回进程内引擎，行为一致。
- 编码顺序：BOM（UTF-8/UTF-16）→ 严格 UTF-8 → GB18030 回退；截断时报告「已部分索引」。
- DOCX 读 `word/document.xml` 的段落、表格单元格；PPTX 按 `slideN.xml` 提取 `<a:t>`；XLSX 用 calamine 按工作表读取并保留表头；PDF 逐页提取，页文本过少时判定为需要 OCR。
- OCR：DB 检测输出的是**收缩后的文字核**，必须按 PaddleOCR 的公式 unclip（`offset = area × 1.6 / perimeter`）才能覆盖完整字形；缺少这一步时首字被裁掉（实测「报」被识别为「服」）。unclip 后同一张截图三类文本置信度 0.98–1.00。
- 检测按连通域得到字符级框，识别前按同行、间距阈值合并为**行框**，CTC 在行级上下文下准确率明显更高。
- 扫描版 PDF：PDFium 渲染页面（目标宽度 1600）后送入同一 OCR 管线，结果带 `page` 与归一化框。

## 5. 调度与恢复

- 每日模式用本地时钟计算「最近一个应执行时刻」，与最近成功时间比较决定是否补做；同一计划日只成功一次。本地时钟跳变会重新计算下一次时刻。
- 空闲模式检测 `GetLastInputInfo` 的空闲秒数；最近 60 分钟内已成功则不再触发，避免空闲期间反复扫描。
- 手动/计划触发都走同一管线：已有任务运行时直接合并请求，不重复创建全量任务。
- 启动时把过期租约的 `running` 作业退回队列，并把未完成的扫描批次标记为 `cancelled`（不作为删除依据）。

## 6. 规则状态

| rule_id | 说明 | 置信度 | 验证情况 |
| --- | --- | --- | --- |
| windows.desktop / documents / downloads / pictures | 系统已知文件夹 | 已验证 | 本机 `SHGetKnownFolderPath` 实跑，含 OneDrive 重定向 |
| windows.onedrive | OneDrive 同步根 | 已验证 | 仅在目录实际存在时登记 |
| wechat.3x.attachments | `Documents\WeChat Files\<账号>\FileStorage\File` | 候选 | 相对结构已在迁移盘实机验证；本机 Documents 下未出现该目录 |
| wechat.4x.attachments | `Documents\xwechat_files\<账号>\msg\file` | 候选 | 同上 |
| wechat.3x.migrated | 盘根/二级 `WeChat Files\<账号>\FileStorage\File` | **已验证** | 本机 `D:\WeChat\WeChat Files\wxid_6049430440012\FileStorage\File` 实机命中 |
| wechat.4x.migrated | 盘根/二级 `xwechat_files\<账号>\msg\file` | **已验证** | 本机 `D:\WeChat\xwechat_files\<两个账号>\msg\file` 实机命中 |
| qq.nt.nt_data_file | `<账号>\nt_qq\nt_data\File` | **已验证** | 本机 QQNT 9.x 实机命中（收文件含 .jpg） |
| qq.nt.nt_data_pic | `<账号>\nt_qq\nt_data\Pic` | **已验证** | 本机实机命中（png/jpg 原图，走 OCR） |
| qq.nt.file_recv | `<账号>\FileRecv` | 候选 | 本机 QQNT 已无此目录，保留给旧版 |
| wecom.attachments | `Documents\WXWork\<账号>\Cache\File` | 候选 | 本机实测命中真实企业微信缓存目录，附件完整性未逐类验证 |
| baidunetdisk.downloads | `Downloads\BaiduNetdiskDownload` | 候选 | 未安装客户端，未验证 |

规则只描述目录、枚举与签名，不含脚本或任意命令（`resources/source-rules/source-rules.json`）。

**规则字段映射**：`RootSpec` 是带 `tag = "type"` 的枚举，枚举级 `rename_all` 只重命名变体名，不会重命名变体字段；缺少 `rename_all_fields = "camelCase"` 时 JSON 里的 `maxDepth` 被静默忽略，迁移盘只探测一层。该问题由实机发现并修复，规则加载测试覆盖了未知 schema，但对未知字段仍然宽容。

## 7. 已知取舍

- 路径规则未经真实客户端验证的一律标「候选」，不宣称自动识别成功。
- 目录枚举跳过重解析点（junction/symlink），避免循环与越界；代价是链接目录内容不被索引。
- 云盘占位判定基于 `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`/`OFFLINE`，未调用 `CfGetPlaceholderStateFromAttributeTag` 细分提供商状态；占位标志参与「未变化」指纹，因此补水（属性清除）即使大小与修改时间不变也会重新解析。
- 三字以上汉字查询用 trigram 精确匹配，代价是不支持词序重排的模糊匹配。
- 混合检索/问答的检索服务尚未接入；模型 Provider、设置与降级提示已就位。

## 8. 性能实测与调优（2026-12-01）

| 阶段 | 变更 | 实测 |
| --- | --- | --- |
| 初版 | 每个文件 `CreateFileW` 取卷序列号/文件 ID | 29k 文件约 8 分钟（~56 文件/秒） |
| 优化 1 | 目录枚举自带元数据（`DirEntry::metadata`），文件标识按需获取 | 29,665 文件 52.6 秒（~560 文件/秒），首批 4.4 秒 |
| 初版解析 | 每个文件启动一次 `extract-worker.exe` | OCR 密集队列约 1.3 个/秒 |
| 优化 2 | 常驻 worker + 请求复用 + 按通道池化，默认 2 条并行通道 | 7.6 个/秒（约 6 倍） |
| 优化 3 | 移除逐文件 `LIKE 'extract:{id}:%'` 取消旧任务（任务表 O(n²) 扫描） | 5 万文件 301 秒 → **8.1 秒** |

### 路径键一致性

来源根的键必须与扫描器产出的路径键使用同一套归一化。早期实现里 `\\?\` 前缀只在显示路径上被清理，来源键仍带前缀，导致包含判断全部失败、文件被误判为删除。现在统一走 `paths::key_for_display`，并有回归测试覆盖扩展前缀根。

### 检索延迟

- 正文候选直接用 `chunk_fts/chunk_trigram JOIN chunks JOIN file_paths` 取路径，去掉「先取 content_id、再 `IN (...)` 反查路径」的两段式：后者在 4.5 万文件库上让一次 46 个 id 的反查耗时 40 ms（规划器退化为路径表扫描）。
- 候选上限收到 300（文件名/正文各一路）。
- 原始命中超过 4,000 时跳过 BM25 排序：FTS5 的 `bm25()` 需要给每条命中打分，`ORDER BY bm25(...)` 会先排序整个命中集；无排序时 SQLite 流式返回并在 LIMIT 处停止。歧义短词（`5G`）因此从 970 ms 降到 17 ms。
- 代价：这类宽泛查询的前 300 条按 FTS 行序取，再由文件名精确度与修改时间排序；对本产品「先找回文件」的目标是可接受取舍。

同时收紧了单文件预算，避免一个文件拖住队列：

- 单文件解码文本上限 512 KiB、最多 300 个片段，超出标记「已部分索引」；
- 不再把 `json/xml/log` 与源码文件当正文索引（仅文件名），这类机器生成内容曾在一个文件里产生数万片段、显著拖慢并稀释搜索。

## 11. 整盘来源与索引库位置

- **默认整机**：`discover::auto_drive_sources` 为每个可读固定盘生成 `SourceKind::Volume` 来源（`rule_id = windows.volume`），由设置 `auto_scan_drives`（默认开）控制；来源页只能停用不能移除，避免重启后被重新登记。关闭开关后不再登记新盘，已有来源保留。
- **来源类型**：`SourceKind::Volume` + `whole_drive`/`ocr_images` 两个字段（迁移 0002）。整盘来源在遍历阶段就用 `is_indexable` 过滤，exe/dll/缓存不会产生索引行。
- **排除目录**：在原有 `Windows`/`AppData`/`node_modules` 等之外，追加 `Program Files*`、`ProgramData`、`Recovery`、`PerfLogs`、`.cargo`、`.gradle`、`.m2`、`.nuget`、`npm-cache`、`.pnpm-store`。实测 D 盘因此少收 4,622 个 `Program Files` 下的帮助文档。
- **覆盖关系**：扫描顺序改为「非整盘根在前、整盘根在后」，整盘根不会被嵌套根短路；同一文件若同时被整盘根与专用来源覆盖，只要有一个来源允许，就按该来源的策略解析。
- **图片 OCR**：若覆盖该文件的来源全是「整盘且关闭 OCR」，则状态直接落为 `metadata_only`、不入队；任一来源开启 OCR 仍会解析。UI 在来源行提供开关，修改后下次扫描生效。
- **索引库位置**：默认目录保留 `location.json` 指针；迁移用 `VACUUM INTO` 生成一致性快照（不受 WAL 影响），重启后按指针打开新库。旧目录不自动删除，避免误删。

## 12. 聊天记录导入

- **边界**：产品只读「导出目录」，不连接聊天客户端、不解密加密库、不写回任何客户端数据。首次启动弹窗征得同意（`chat_import_consented`），开关与目录保存在设置里。
- **存储**：迁移 0003 建 `chat_sources`（平台、账号、导出文件、指纹、消息数）与 `chat_messages`（会话、发送人、时间、类型、正文、去重键），配 `chat_messages_fts`（bigram 词流）与 `chat_messages_trigram`。
- **解析**：`.txt` 按 `YYYY-MM-DD HH:MM:SS 发送人(id)` 分块；`.jsonl` 为规范化交换格式；`.db` 打开只读副本后按表/列名启发式映射（`StrContent`/`content`/`msg`、`StrTalker`/`talker`、`CreateTime`/`time` 等），列值按 SQLite 动态类型转换，兼容整数 ID 与文本混用。
- **增量**：文件指纹 = 大小 + 修改时间；未变化则跳过。导入在单事务内替换该来源的旧消息，先清 FTS 再重建。- **搜索**：复用 `text::plan_query` 的中文 bigram 方案，`bm25` 排序，支持会话过滤；结果只暴露片段与导出文件路径，点击「定位导出文件」。
- **自动化**：聊天导入挂在流水线里、扫描结束之后、正文解析之前执行（`chat_import_enabled` 时），新导出文件无需手动点按钮。
- **未包含**：自动密钥提取与 SQLCipher 解密（研究项）。微信 4.x 的 `Weixin.dll` 静态链接 SQLCipher，无 CNG PBKDF2 导入，需按版本定位 KDF 后再接入本导入管道。

## 9. 进程与资源

- `extract-worker.exe` 常驻，按通道复用；请求超时（150 秒）或进程退出时杀掉并重建，文件回退到进程内引擎，因此单个坏文件不会卡住队列。
- OCR 会话与 PDFium 绑定均为进程级单例，由互斥锁串行保护；ONNX Runtime 静态链接，安装目录只需模型文件。
- 数据库单写者 + WAL；解析在数据库事务之外进行，只有提交片段时短暂持有写锁。

## 10. 语义检索与问答（M4）

- **默认关闭**：`embedding_enabled` / `chat_enabled` 都来自设置；关闭时不构造任何 Provider，关键词检索与 OCR 完全不受影响。失败时 `search_with_embedder` 捕获错误、追加「语义不可用」提示并返回关键词结果。
- **Provider 选择**：模型页可选「本机 Ollama」或「OpenAI 兼容」；OpenAI 兼容的 `base_url` 含版本段（如 `.../compatible-mode/v1`），请求发往 `{base}/embeddings` 与 `{base}/chat/completions`。环境变量 `MODEL_OPENAI_BASE_URL` / `MODEL_OPENAI_API_KEY` / `MODEL_EMBEDDING_MODEL` / `MODEL_OPENAI_MODEL` 优先于设置，便于部署时注入凭据而不改写用户配置；Key 不写入日志。
- **批次大小**：`Embedder::batch_size()` 由实现决定（Ollama 16、OpenAI 兼容 10、Mock 16）。DashScope `text-embedding-v4` 超过 10 条会返回 `batch size is invalid`，固定 16 会让整批失败且不写入向量。
- **身份隔离**：向量按 `(provider, model, revision, dims)` 建档；维度不一致在写入前拒绝（`validate_vector`），不同模型的向量不会混算。BLOB 用小端 f32，读取时校验长度与维度。
- **融合**：关键词与语义各取前 100，按 `1/(60+rank)` 做 RRF；文件名完全匹配额外加分，保证订单号、型号等精确查询不被语义结果挤掉。语义候选设有 0.35 的余弦下限，避免无关片段进入证据。
- **向量规模**：首版在内存中精确扫描，上限 50,000 条 / 256 MiB；超出时页面显示「部分覆盖」，全文仍覆盖全部来源。
- **证据与引用**：最多 6 条互不重复的文件，编号 E1…En，连同文件、路径、定位一起发给模型；回答里只接受本次发送过的编号，非法编号被忽略并标记降级；模型不给引用时提示「以证据原文为准」；无证据直接回答未找到。
- **可验证性**：`LOCAL_SEARCH_MODEL_MOCK=1` 让应用改用确定性 Mock Provider，可在没有模型服务的机器上跑通「建库→混合检索→引用问答」整条 UI 链路；这是环境变量，不是界面开关。真实链路已用 DashScope 兼容端点（`text-embedding-v4` + `qwen3.6-flash`）实测，见 `docs/verification.md`。
- **取消**：扫描与向量建库按批次检查取消标志；问答的取消是协作式的——界面立刻停止等待并丢弃迟到的结果，但已发出的非流式模型请求本身不会被网络层中断。真正的流式中断需要后续接入流式协议。
- **已知边界**：Ollama 的 `/api/embed` 与 `/api/chat` 为非流式实现；流式回答未实现；Ollama 分支本机未实测（无服务），DashScope 兼容分支已实测。
