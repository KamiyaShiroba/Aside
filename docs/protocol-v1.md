# Aside 协议 v1

> 状态：M3.1 实现"发现"和"握手"；配对（M3.2）、会话与媒体（M3.3+）在后续阶段补充到本文档。
> 代码：`host/crates/aside-proto/src/v1/`（主机端和客户端共用）。

## 1. 发现（mDNS）

- 服务类型：`_aside._tcp.local.`，实例名 = 电脑名。
- 端口：主机控制端口（TCP），默认 **47150**；被占用时改用系统分配的端口，以广播出来的为准。
- TXT 记录：

| 键 | 含义 |
|---|---|
| `v` | 协议主版本，当前 `1` |
| `id` | 主机唯一 ID（UUID，和 `identity.json` 相同） |
| `name` | 电脑名（显示用） |
| `fp` | 主机证书 SHA-256 指纹（小写十六进制，64 位） |

- 客户端需要持有安卓的 `MulticastLock` 才能收到组播；Android 17 起还需要运行时权限 `ACCESS_LOCAL_NETWORK`（否则发组播、连局域网地址都会被系统拒绝，EPERM）。
- 地址选择：同一主机常先只通告 IPv6、随后才带上 IPv4。客户端对每次通告里新出现的地址补做探测；只要有 IPv4 就只用 IPv4（主机目前只监听 IPv4）。
- TXT 内容未经认证，只用于列表显示和初步筛选；真正的身份确认靠 TLS 证书指纹（配对时固定，见 M3.2）。

## 2. 控制连接

- 一条 TCP 连接 + **TLS 1.3**，双向证书认证：
  - 主机用自己的长期证书（RSA-2048，和兼容层共用 `server-cert.pem`）。
  - 客户端用自己生成的长期证书（ECDSA P-256，首次启动生成，保存在 App 私有目录）。
  - 客户端校验主机证书的 SHA-256 指纹：未配对时和 mDNS TXT 里的 `fp` 比对；配对后和配对时固定的指纹比对。证书链和主机名不校验（自签名）。
  - 主机接受任何客户端证书完成 TLS，再按证书判断是否已配对（未配对的客户端只能做握手和配对）。
- 分帧：每条消息 = 4 字节大端长度 + UTF-8 JSON。单条消息上限 64 KiB，超出即断开。
- 消息 JSON 带 `"t"` 字段表示类型，字段名用 camelCase。

## 3. 握手

客户端连接后先发 `hello`，主机回 `welcome`（或 `error` 后断开）：

```json
{ "t": "hello", "proto": 1, "app": "0.1.0", "deviceId": "…", "deviceName": "Xiaomi Pad 8", "caps": [] }
{ "t": "welcome", "proto": 1, "host": "0.0.0", "hostId": "…", "hostName": "OMEN10-KAMIYA", "paired": false, "trusted": false, "caps": [] }
{ "t": "error", "code": "protoUnsupported", "message": "…" }
```

- `proto`：协议主版本。主版本不同就回 `error`（`protoUnsupported`），客户端提示"请更新电脑端 / 平板端"。
- `deviceId`：客户端识别码（安卓 `ANDROID_ID` 的哈希，设计文档 §4.2）；主机按它和证书识别设备。
- `paired` / `trusted`：这台客户端（按证书）是否已配对、是否受信任（§11.2）。
- `caps`：能力列表（字符串），v1 先留空，后续阶段按需加（例如 `hevc10`、`hdr10`、`viewOnly`）。
- 握手后连接保持，用于后续的配对和会话消息；M3.1 里客户端探测完即关闭。
- 错误码：`protoUnsupported`、`notPaired`、`badRequest`、`busy`。
