# 微信 / QQ 聊天库解密研究记录（B 阶段）

状态：**研究中**。目标是在用户同意的前提下，只读地取出本机微信 4.x / QQNT 消息库，导出为普通 SQLite，再走已有的「聊天记录导入」管道（`crates/search-core/src/chat.rs`）。

## 已确认的事实（本机实测，2026-12-02）

| 项 | 证据 |
| --- | --- |
| 微信版本 | 4.2.0.53，主程序 `Weixin.exe`，代码在 `C:\Program Files\Tencent\Weixin\4.2.0.53\Weixin.dll`（194.7 MB） |
| 消息库 | `D:\WeChat\xwechat_files\<账号>\db_storage\message\message_0–5.db`、`message_fts.db`、`media_0.db`；QQNT 为 `Documents\Tencent Files\<uin>\nt_qq\nt_db\nt_msg.db` |
| 加密 | 所有库文件头都不是 `SQLite format 3`，是 SQLCipher 密文 |
| 进程内存可读 | 以 `PROCESS_VM_READ` 打开 `Weixin.exe` / `QQ.exe` 成功（同用户，无需管理员） |
| 加密实现 | `Weixin.dll` 内静态链接 OpenSSL + SQLCipher：含 `cipher_page_size`、`cipher_compatibility`、`kdf_iter`、`hmac_sha512`、`OpenSSL`、`libcrypto` 等字符串 |
| 不能挂系统 API | 导入表里只有 `bcrypt!BCryptGenRandom`，**没有** `BCryptDeriveKeyPBKDF2` / `BCryptGenerateSymmetricKey` / `BCryptDecrypt`；`bcrypt.dll` 里也没有对应函数名字符串（非 `GetProcAddress` 动态加载） |

结论：无法像某些 Electron 应用那样通过 hook Windows CNG 拿到口令；必须在 `Weixin.dll` 内部定位 SQLCipher 的 KDF/解密函数。

## 已定位的代码/数据地址（本机该版本）

PE 布局：

```
.text    VA 0x180001000  raw 0x400      size 0x7809000
.rdata   VA 0x18780A000  raw 0x7809400  size 0x3BB0A00
```

SQLCipher 字符串（`.rdata`）：

| 字符串 | VA |
| --- | --- |
| `cipher_page_size` | `0x1893126D8`、`0x189B99517` |
| `cipher_compatibility` | `0x1893125B8`、`0x189773C97` |
| `kdf_iter` | `0x1893125DF` 等 9 处 |
| `hmac_sha512` | —（在 `0x163153936` 附近，文件偏移） |
| `unsupported key derivation function` | `0x1897A2EB4` |

代码引用（`rizin /r <VA>`）：

```
0x1815db626  lea rdx, [0x1893126D8]   ; "cipher_page_size"
0x185a50dce  lea rdx, [0x1893126D8]
0x185a5116c  lea rdx, [0x1893126D8]
```

`0x185a50dce` 所在函数（rizin `af`）：`size = 5108` 字节，函数体是连续 `lea rdx, "<pragma 名>"` + `call 0x185a479c0`（字符串比较）+ `jz` 分派，覆盖 `cipher_page_size`、`cipher_default_page_size`、`cipher_use_hmac`、`cipher_hmac_algorithm`、`cipher_kdf_algorithm`、`cipher_salt` 等。**可以判定为 SQLCipher 的 `sqlcipher_codec_ctx_set_pragma`。**

## 尚未解决的关键点

- `sqlcipher_cipher_ctx_key_derive` / `sqlite3_key_v2` 的地址未定位。
- `unsupported key derivation function` 字符串**没有直接代码引用**（`/r` 为空），说明它存在于错误消息表里、由数据表间接引用；需要先找到表项再回溯引用，或改用 Ghidra/IDA 的交叉引用视图。
- `sqlcipher_codec_ctx_set_pragma` 无直接调用者（`/rc` 为空），说明它通过函数指针（codec 结构体）调用，静态直接调用链走不通。

## 复现工具

本机已安装（均在 `target/tools`、Python 环境，不入库）：

- Rizin 0.9.1：`target/tools/rizin/rizin-win-installer-clang_cl-64/bin/rizin.exe`
- Python `pefile`、`capstone`、`frida` 17.30（`frida-tools`）
- Frida 已实测可 attach `Weixin.exe` 并读取模块内存：`Weixin.dll` 运行时基址 `0x7fffb3b20000`（每次启动会变），静态 VA 换算：`runtime = base + (VA - 0x180000000)`

仓库内保留的研究脚本：

- `scripts/research/string_va.py <字符串>`：求字符串 VA
- `scripts/research/ptr_to_va.py <VA>`：查指针表引用
- `scripts/research/crypto_imports.py`：列出 Windows 加密 API 导入（证明没有 CNG PBKDF2）

## 建议的下一步（按性价比排序）

1. **运行时抓取（需要重启一次微信）**：用 Frida spawn `Weixin.exe`，在 `sqlcipher_codec_ctx_set_pragma`（静态 VA `0x185a50dce`，运行时按模块基址换算）上下断点/Interceptor，记录微信打开 `message_*.db` 时设置的 `cipher_page_size`、`kdf_iter`、`cipher_hmac_algorithm` 等参数；同时用 `.pdata` 枚举 codec 区域函数，找 `set_pass`（负责把口令交给 KDF）。
2. **内存候选 + 快速校验**：若最终确认是 raw key（`PRAGMA key = "x'...'"`），可直接在内存里扫 32 字节候选并用"解一页 + 验 HMAC"微秒级校验；若是口令 + PBKDF2（默认 256000 次），单候选约 100–200 ms，必须先用第 1 步缩小到密钥缓冲区所在函数。
3. **Ghidra 导入 `Weixin.dll`**（需 JDK；本机未装）：反编译 `sqlcipher_codec_ctx_set_pragma` 的调用者（codec vtable 初始化），顺藤摸到 `set_pass` 与 KDF。
4. **横向对照 QQNT**：`nt_msg.db` 的加密方案可能更简单（部分版本为固定密钥派生），值得单独分析。
5. **外部工具对照**：用社区已有的 4.x 解密工具产出一次解密副本，仅用于验证我们自己的定位与 SQLCipher 参数（不集成其二进制）。

## 运行时实验结果（2026-12-02，Frida 17.30）

已完成的实验：

1. `spawn` / `attach` `Weixin.exe` 均成功；`Weixin.dll` 运行时基址可读（示例 `0x7fffaa140000`），静态 VA 换算 `runtime = base + (VA - 0x180000000)` 有效。
2. 在 `kernelbase!CreateFileW`、`ntdll!NtCreateFile`、`ntdll!NtOpenFile` 上安装 Interceptor 成功，能抓到系统缓存库（`...\Microsoft\Windows\Caches\*.db`）的打开。
3. 但**未捕获任何微信消息库**（`D:\WeChat\xwechat_files\...\message_*.db`、`nt_msg.db`）的打开，即使从「进入微信」登录前后完整覆盖启动过程。
4. 在 `sqlcipher_codec_ctx_set_pragma`（静态 VA `0x185a50dce`）上的钩子始终没有命中；且该钩子因 `Weixin.dll` 加载晚于脚本注入而首次安装失败（需要重试）。

推断（尚未证实）：

- 微信可能在自己的代码里直接发 `syscall`（绕过 ntdll/内核基座导出），因此用户态 API 钩子看不到文件访问；
- 或者消息库由另一个进程（非 UI 主进程）打开，需要跨进程/内核级观察。

结论：**仅靠用户态 API 钩子拿不到微信 4.2 的库访问与密钥**。下一步需要换手段：

- 内核级/ETW 追踪（Procmon 或 ETW FileIO provider），确认是哪个进程、哪条系统调用打开 `message_*.db`；
- 或在 Ghidra 中定位 `sqlcipher_codec_ctx_set_pass` / KDF，直接在 KDF 入口挂钩（前提是能找到函数地址，且微信没有反调试）。

## Procmon 内核追踪结果（2026-12-02，管理员权限）

用 Process Monitor 记录一次「关闭微信 → 启动 → 进入微信」全过程的 FileIO，过滤出 1,430 条与消息库相关的记录：

| 进程 | 事件数 | 说明 |
| --- | --- | --- |
| `Weixin.exe`（PID 32908） | 782 | **主进程自己打开** `message_*.db`、`key_info.db`、`contact.db` 等 |
| `QQ.exe` | 392 | 打开 `nt_msg.db` / `nt_msg.db-wal` |
| `TQClient.exe` | 225 | QQ 的辅助进程 |
| `SearchProtocolHost.exe` | 15 | Windows 搜索在扫描这些库文件（与本项目无关） |
| `WeChatAppEx.exe` | 1 | 渲染进程，几乎不碰库 |

结论修正：**微信消息库确实由主进程通过标准 FileIO 打开**，用户态钩子是看得到的；之前 Frida 实验没抓到，是启动/登录时序问题（钩子安装与登录动作的先后），不是直接 syscall 绕过。另行验证：attach 到 `Weixin.exe` 后 hook `kernelbase!CreateFileW` 能稳定抓到插件 DLL 的加载，说明 Interceptor 在该进程有效。

## 新线索：`key_info.db` 与密钥材料

Procmon 显示微信启动时会读写：

```
D:\WeChat\xwechat_files\all_users\login\<wxid>\key_info.db
D:\WeChat\xwechat_files\all_users\login\<wxid>\key_info.db-wal
```

检查结果（明文 SQLite，非加密）：

```
表：LoginKeyInfoTable
列：user_name_md5, key_md5, key_info_md5, key_info_data
行数：151
key_info_data：180 字节 BLOB，形如 0a a8 01 (protobuf field1,len=168) + 168 字节负载
```

同一账号的多行数据只有少量字节不同、后半段几乎完全一致，说明是「每登录一次一条记录」的密钥材料，且带有机器/用户绑定的加密。

代码引用（`rizin /r`）：

```
"LoginKeyInfoTable"  0x18300dfc7 / 0x18300eb00 / 0x18300fe82
"key_info_data"      0x180f9c604
"_USER_KEYINFO"      0x18923bcf0（被同一访问器引用）
```

`0x180f9c604`（396 字节）是行访问器：按列名取 `key_info_data`，再调用 `0x18232xxxx` 一组辅助函数；解密/派生逻辑在其调用方（间接调用，`/rc` 查不到直接调用者）。

## 下一步（推荐）

再一次「Frida spawn + 进入微信」：这次同时 hook

- `0x18300eb00`（引用 `LoginKeyInfoTable` 的加载函数）；
- `0x180f9c604`（`key_info_data` 行访问器）；
- `kernelbase!CreateFileW`（用于确认 `key_info.db` 的读取时刻），

在登录过程中 dump 参数与返回缓冲区，定位解密后的 32 字节密钥。钩子有效性已在上一轮单独验证。

如果 key 是机器绑定的（非 DPAPI），仍需定位解密函数本体；届时用 Ghidra 只分析 `0x18300eb00` 及其调用链即可，不必全量反编译 194 MB。

## 第二轮 Frida：在 key_info.db 打开瞬间安装钩子

做法：spawn 微信 → 脚本先 hook `kernelbase!CreateFileW`（此时 `Weixin.dll` 还没加载）→ 当捕获到 `key_info.db` 打开时，立刻用 `Process.getModuleByName('Weixin.dll')` 计算基址并安装 `0x18300eb00` / `0x180f9c604` 钩子，然后再放行文件打开。

结果：

- 钩子安装成功：`install reason=key_info.db open base=0x7fffa8020000`，两个目标地址均 `hooked`。
- **完整捕获到消息库打开序列**（证明时序与钩子都对）：
  `key_info.db` → `message_5.db`、`biz_message_2.db`、`message_2.db`、`biz_message_0.db`、`biz_message_3.db`、`message_4.db`、`biz_message_5.db`、`message_0.db`、`message_6.db`、`message_1.db`、`message_3.db`、`biz_message_1/4.db`，以及各自的 `.factory\vacuum`、`.factory\renew` 副本。
- 但 `0x18300eb00` 与 `0x180f9c604` 这两个钩子**没有触发**：说明它们不是登录路径上真正读写 `key_info_data` 的函数（很可能只是同模块里的查询构造/行访问辅助，或者该表在登录时只写不读）。

当前缺口：仍未定位「读取 `key_info_data` → 解密出库密钥」的函数。

## 下一步（需要 Ghidra 级分析）

1. 用 Ghidra 导入 `Weixin.dll`（或只加载 codec 区域），从 `LoginKeyInfoTable` / `key_info_data` 字符串的交叉引用出发，沿调用链找到解密函数（预期会调用 OpenSSL AES/HMAC 或腾讯自研 SecurityUtil）。
2. 找到后回到 Frida：在解密函数入口 dump 输入 blob、在返回处 dump 输出（32 字节密钥或密钥结构）。
3. 用找到的密钥尝试解密 `message_0.db` 副本；若成功，接入产品的 `chat-export` 导入管道。

替代路线：确认 WeChat 是否以 raw key（`PRAGMA key = "x'…'"`）方式打开库；若是，可在内存中定位 salt 附近的 32 字节候选并逐个验证（需要自实现 SQLCipher 4 页解密或用可用的 SQLCipher 绑定；本机 `sqlcipher3-binary` 无 Windows 轮子，需要自建）。

## 第三轮 Frida：内存访问监控（未得出结论）

思路：hook `CreateFileW` 拿到 `key_info.db` 句柄 → hook `ReadFile` 在返回缓冲区里搜索 `key_info_data` 的 16 字节公共常量 → 命中后对该页启用 `MemoryAccessMonitor`，让下一次读取报出指令地址。

结果：脚本注入与 `CreateFileW` 钩子正常（send ready），但两次运行都没有再观察到 `key_info.db` 的打开事件，也没有 pattern/access 事件；`sqlite3` 读库可能走内存映射或与钩子时序冲突。该路线**未得出结论**，需要更精细的注入时序或换工具。

## Ghidra 路线受阻

Ghidra 12.2 发行包 543 MB，本机到 GitHub 的下载速度约 1 MB/min（JDK 190 MB 同样），按此速度需要 9 小时以上，本轮放弃下载。已下载部分仅为 JDK 的前几 MB。

**结论：B 阶段（自动解密微信 4.2）在当前网络与工具条件下无法继续推进。** 已确认的技术事实与地址均记录在上文，后续可在具备以下条件时继续：

- 能快速获取 Ghidra/IDA 的环境（离线包或更快的网络）；
- 或允许使用社区已有的 4.x 解密工具做一次对照导出；
- 或接受在虚拟机中做更激进的动态分析。

## Ghidra 环境（已就绪）

- JDK 25（Temurin 25.0.5.1）+ Ghidra 12.2 已下载并解压到 `target/tools`（Ghidra 12 需要 JDK 25，JDK 21 会被拒绝）。
- 用 aria2 多连接下载解决了 GitHub 单连接约 0.07 MB/s 的问题（16 连接后 543 MB 约 7 分钟）。
- 导入 `Weixin.dll`（`-noanalysis`）+ 自定义脚本反编译了 4 个候选函数：
  - `0x18300dfc7`、`0x18300eb00`、`0x18300fe82`（引用 `LoginKeyInfoTable`）
  - `0x180f9c604`（引用 `key_info_data` / `_USER_KEYINFO`）
  结果显示它们是 **SQL 字符串构造与行访问辅助函数**，不包含 AES/HMAC/KDF 逻辑；真正的解密路径不在其中。
- 已启动一次**全量分析**（`-analysisTimeoutPerFile 5400`，后台运行），用于获得完整调用图后再定位解密函数。

## 社区资料给出的关键机制（外部资料，未经本机验证）

多份开源工具文档描述了微信 4.x（WCDB）的密钥缓存方式与 SQLCipher 4 校验公式：

- 进程内存中缓存的是 **raw key**，形如 `x'<64 位 hex 加密密钥><32 位 hex salt>'`；工具通过扫描该模式并用数据库 salt 匹配来定位密钥。
- SQLCipher 4 页校验（page 1）：
  ```
  mac_salt = salt XOR 0x3a
  mac_key  = PBKDF2-HMAC-SHA512(enc_key, mac_salt, 2, 32)
  valid    = HMAC-SHA512(mac_key, page1[16:4032] + pack('<I', 1)) == page1[4032:4096]
  ```
  即 page=4096、HMAC 64 字节、KDF 仅 2 轮（raw key 模式）。

参考：[wechat-decrypt](https://gitea.com/josephdavis/wechat-decrypt)、[wechat-4.1.12-decrypt](https://github.com/stargazer-2026/wechat-4.1.12-decrypt)、[wechat-decrypt (328336690)](https://github.com/328336690/wechat-decrypt)。

本机尝试：用 message_0.db 的 salt（`702a643907af07d4658b3d24f4235575`）在 `rw-` 内存中搜索 ASCII 与 UTF-16 形式，命中不稳定（一次 9 处、登录后 0 处），说明密钥字符串可能是短生命周期的临时对象或二进制形式，尚未拿到可用密钥。

## 下一步（下次继续）

1. 依据上面的 raw key 格式实现**独立提取器**：Frida 侧 monitor `message_*.db` 打开，在 open 后立即高频扫描 `x'<96 hex>'` 模式（ASCII + UTF-16），命中后用 HMAC 公式校验并解密。
2. 或等全量 Ghidra 分析结束，从 `key_info_data` 的消费者向下追到解密函数。
3. 或直接对照社区工具产出的解密副本验证我们的实现。

## 第四轮：DB 打开瞬间抓密钥（未成功）

改进了注入时序：Frida spawn → `CreateFileW` 钩子 → 在 `message_*.db` / `biz_message_*.db` 打开回调里异步扫描内存。已完整捕获打开序列（message_0–6、biz_message_0–5 及 `.factory\vacuum`、`.factory\renew` 副本）。

但多次扫描均未获得可用密钥：

- 二进制 salt 在 `rw-` 内存命中 7–8 处，但 ±2 KB 内**没有任何 32 字节候选**能通过 SQLCipher-4 HMAC 校验（命中的是页缓存，不是 codec 上下文）。
- ASCII salt 命中若干，±256 字节内没有 `96 位 hex` 的密钥字符串。
- UTF-16（QString 风格）salt 扫描 0 命中。

推断：微信 4.2.0.53 可能使用**口令 + PBKDF2（256000 轮）**而非 raw key，口令/派生密钥只存在于 codec 结构体中，且不以 salt 为邻接特征；这需要定位 codec 结构体（静态分析）才能读取。

## 第五轮：按社区工具源码实现通用扫描（未命中）

审查了 [328336690/wechat-decrypt](https://github.com/328336690/wechat-decrypt) 的 `find_all_keys.py`（MIT，纯 Python + ctypes，无网络/写操作），其算法为：

- 遍历 `db_storage` 下所有 `.db` 的 page1，取 salt；
- `ReadProcessMemory` 扫描全部可读区域，正则 `x'([0-9a-fA-F]{64,192})'`；
- 96 位时前 64 位为 enc_key、后 32 位为 salt；用 `mac_salt = salt XOR 0x3a`、`mac_key = PBKDF2-HMAC-SHA512(enc_key, mac_salt, 2, 32)`、HMAC 覆盖 `page1[16:4032] + <I 1`、比对 `page1[4032:4096]` 校验。

本机按同一算法实现并循环扫描（含登录后、打开会话时）：

```
dbs=31 salts=31
round 0..12: hex_matches=0 keys=0
```

**内存中不存在 `x'<hex>'` 形式的 raw key 字符串**（ASCII 与 UTF-16 都没有）。结合此前二进制 salt 邻域校验全部失败，可以判断：

> 微信 **4.2.0.53** 与社区工具针对的 4.0/4.1 在密钥缓存方式上不同（很可能已移除该明文缓存，或改为仅保存派生后的二进制密钥且不再与 salt 相邻）。

这意味着方案 2（社区工具）对本机版本大概率同样无效；除非找到已适配 4.2 的工具或做版本级逆向。

## 结论

B 阶段（自动解密微信 4.2）在当前条件下**无法完成**：

- 用户态 API 钩子、Procmon、Ghidra 反编译、内存模式扫描均已尝试；
- 密钥材料的唯一线索是 `key_info.db` 的 180 字节加密负载，但解密函数未定位；
- 社区 raw-key 方案针对 4.0/4.1，本机 4.2.0.53 不适用。

后续如要继续，需要：适配 4.2 的密钥提取工具、或对 `key_info.db` 解密路径做完整逆向（Ghidra 全量分析因 `AddressTableAnalyzer` 异常无法完成，需要禁用该分析器或换 IDA）。

## 与产品的关系

解密成功之前，产品侧的 A 阶段（导出目录 + 消息索引 + 聊天搜索）已可用；解密器成功后只需：

```
读取密钥 → 复制 message_*.db → 解密到 chat-export/<platform>/<account>/<file>.db → 触发现有 import_dir()
```

不需要改搜索/索引层。所有操作只读原库；导出文件独立存放，可随时删除。
