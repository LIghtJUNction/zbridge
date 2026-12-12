# zbridge

<!-- readmeter:views -->
![README](https://github.com/LIghtJUNction/gh-readmeter/releases/download/portfolio-readmeters/repo-1467686758.gif)![README views (estimated)](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2FLIghtJUNction%2Fgh-readmeter%2Freleases%2Fassets%2F872088103&query=%24.download_count&label=README%20%E6%9F%A5%E7%9C%8B%E6%AC%A1%E6%95%B0%EF%BC%88%E4%BC%B0%E7%AE%97%EF%BC%89&style=flat-square&labelColor=24292f&color=087f70)
<!-- /readmeter:views -->

zbridge 为 Project Z 提供 CLI 与图形界面之间的 Rust 协议层。应用通过同一组能力、状态、事件和明确命令接口连接不同前端，让桌面窗口与后续移动界面复用应用逻辑。

核心依赖 `std`、`serde` 和 `serde_json`。身份认证、实际命令执行、网络传输和界面绘制由宿主负责；宿主把已经授权的连接绑定到 `Host`，再交给 `dispatch` 处理请求。[核心入口](src/lib.rs) · [宿主接口](src/host.rs)

## 包内能力

| 接口 | 作用 |
| --- | --- |
| `Request` / `Response` | 协议版本、请求关联、后端代次与结果类型 |
| `encode_request` / `decode_request` | 有界请求编码与严格字段检查 |
| `encode_response` / `decode_response` | 有界响应编码与结构检查 |
| `Response::validate_for` | 检查响应是否属于原请求、代次、资源或命令 |
| `Host` / `dispatch` | 在宿主授权边界内分发能力、状态、事件和命令 |
| `EventBuffer` | 为尚无事件源的应用提供有界、仅驻留内存的日志窗口 |

宿主已有事件日志时，可以直接投影它的内容。ssmcp 的适配器复用现有 attach 日志，避免在中间层再保存一份进程历史。[事件缓冲区实现](src/events.rs)

## 协议版本 1

每个请求都包含 `version`、`id` 和 `operation`。先读取 `capabilities`，保存响应中的 `generation`，再用它提交后续读取或明确命令。代次变化时重新读取能力，并保留正在执行命令的原始请求记录。[协议类型](src/protocol.rs)

```json
{
  "version": 1,
  "id": "capabilities-1",
  "operation": { "op": "capabilities" }
}
```

| 操作 | 输入 | 返回 |
| --- | --- | --- |
| `capabilities` | 无身份参数 | 当前连接可读取的资源、可执行的命令、事件能力和大小限制 |
| `state` | `generation`、`resource`、`query` | 一个有 schema 版本的当前状态；有原子修订号时附带 `revision` |
| `events` | `generation`、可选 `cursor`、`limit`、`wait_ms` | 有顺序的事件页、下一游标、实时边界和保留缺口 |
| `command` | `generation`、`command`、`arguments` | 原生命令回执，或带效果信息的错误 |

`generation` 是宿主返回的完整、不透明标识。前端比较整个值，不解析它的内部结构。`id` 用于关联请求与响应；命令重试所需的幂等性由具体宿主操作定义。

### 无损计数器

`Counter` 在 JSON 中始终编码为十进制字符串。这样超过 JavaScript 精确整数范围的事件游标仍能完整传递，例如 `"9007199254740993"`。解码拒绝数字 JSON、负数、前导零和超过 `u64` 范围的值。

```rust
use zbridge::Counter;

fn main() -> Result<(), serde_json::Error> {
    let cursor = Counter(9_007_199_254_740_993);
    let encoded = serde_json::to_string(&cursor)?;
    assert_eq!(encoded, "\"9007199254740993\"");
    Ok(())
}
```

完整的编码示例在 [examples/protocol.rs](examples/protocol.rs)。它使用内存中的示例代次构造能力读取、状态读取、事件读取和明确命令帧，并检查无损计数器。

```sh
cargo run --example protocol
```

## 状态、事件与内存边界

事件页中的 `next_cursor` 是下一次读取的位置。显式传入上次的游标即可继续读取；省略 `cursor` 会从调用开始时的实时边界等待新事件。若调用期间的事件突发超过保留窗口，响应通过 `retention_gap` 报告缺口，前端据此刷新当前状态。

状态与事件共享后端代次，读操作保持宿主的消息和任务语义。观察状态的请求不应领取用户消息、确认任务完成或获得管理者身份；这些行为由各自明确操作和原授权规则控制。

| 边界 | 核心限制 |
| --- | --- |
| 请求或响应帧 | 256 KiB |
| `query` / `arguments` | 32 KiB，JSON object |
| 一页事件 | 最多 128 条、128 KiB |
| 事件等待 | 0–1,000 ms，默认 0 |
| 能力目录 | 资源与命令合计最多 128 项 |
| 默认 `EventBuffer` | 2 MiB、最多 512 条、每条最多 64 KiB |

宿主可以进一步收紧这些上限。缓冲区按字节数和条数淘汰旧事件，释放宿主连接时也释放其内存；磁盘历史加载由应用另外定义。[编码边界](src/bounded.rs) · [事件边界](src/events.rs)

## 授权与命令结果

`Host` 保存连接的实际授权，协议请求中没有 `caller`、`owner` 或 `attribution` 字段。`dispatch` 在操作前检查授权和代次，并在异步操作结束后再次检查；宿主还应在执行具体修改前复核自己的权限状态。

命令回执描述原生操作的结果。例如 worker 缩容回执可以仍含 `resize_pending: true`，因为真实 worker 尚在完成退出握手。前端应按回执字段展示当前状态，并继续观察后续变化。

`error.effect` 帮助界面表达错误发生时的执行状态。`none` 表示错误路径没有报告可能的修改；`may_have_occurred` 表示操作可能已产生效果，需要先查看当前状态或原任务记录。连接中断、命令后授权失效和迟到响应都应保留原请求记录，避免自动重放。

宿主实现 `Host::command` 时，应对已经开始执行后的 I/O 或传输失败调用 `BridgeError::uncertain()`。前端收到响应后调用 `validate_for(&original_request)`；错误响应也应保留它实际返回的代次，不把旧命令重新绑定到当前窗口。[分发与效果检查](src/host.rs) · [响应校验](src/validation.rs)

## ssmcp 接入

ssmcp 在现有 attach 服务上提供两个公开入口。进程内前端通过 `ssmcp::session::attach::Handle::frontend(read_only)` 获得 `Frontend`；独立进程通过 `RemoteFrontend::connect(directory, read_only)` 连接已有私有 attach endpoint。两者使用实际 attach lease；显式连接负责选择观察模式或申请独占写入租约。

当前 ssmcp 适配器提供 `runtime`、`terminals` 和已配置时的 `workers` 状态。写入租约可调用 `terminal.write`、`terminal.resize` 和已配置 worker 池的 `workers.resize`。worker 缩容继续使用原来的任务与退出握手，具体远程管理者身份仍由原生 worker 协议维护。

`RemoteFrontend::request` 接收 `zbridge::Request`，返回校验后的 `Response`；`close()` 等待释放租约的确认。它适合直接作为 zgpui 消费层的显式 transport callback。嵌入式 `Frontend` 释放时归还自己的租约，宿主关闭后现有前端失效。

## 构建与验证

包声明 Rust 1.85、Edition 2021。协议代码未依赖终端或图形框架；桌面与移动宿主仍需完成各自的传输、生命周期和平台构建验证。Android / iOS 实机与完整 GUI 产品不在当前已验证范围内。

```sh
cargo test --all-targets
```

[协议测试](src/tests.rs)检查身份字段拒绝、代次变化、授权失效、命令效果、游标顺序和字节限制。ssmcp 适配测试使用真实 attach lease、私有 IPC 及 Runtime/worker 池夹具；运行结果由对应项目的构建记录提供。

## 许可证

[MIT](LICENSE)。
