# Aside 协议 v1

> 状态：M3.1 发现与握手，M3.2 配对；会话与媒体（M3.3+）在后续阶段补充到本文档。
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
{ "t": "welcome", "proto": 1, "host": "0.0.0", "hostId": "…", "hostName": "OMEN10-KAMIYA", "paired": false, "trusted": false, "inputBlocked": false, "caps": [] }
{ "t": "error", "code": "protoUnsupported", "message": "…" }
```

- `proto`：协议主版本。主版本不同就回 `error`（`protoUnsupported`），客户端提示"请更新电脑端 / 平板端"。
- `deviceId`：客户端识别码（安卓 `ANDROID_ID` 的哈希，设计文档 §4.2）；主机按它和证书识别设备。
- `paired` / `trusted`：这台客户端（按证书）是否已配对、是否受信任（§11.2）。
- `inputBlocked`：电脑端对这台设备开了"禁用输入"。"仅观看"是平板自己的开关（每台电脑单独记）；电脑端的"禁用输入"优先，开着时平板的"仅观看"锁定为开、不能关。
- `caps`：能力列表（字符串），v1 先留空，后续阶段按需加（例如 `hevc10`、`hdr10`、`viewOnly`）。
- 握手后连接保持，用于后续的配对和会话消息；M3.1 里客户端探测完即关闭。
- 平板在发现期间每 4 秒重新握手一次，连续 2 次失败算离线；下拉刷新立即重新握手（包括 mDNS 没找到的已配对电脑，用上次的地址）。主机退出时发 mDNS goodbye，平板马上标为离线。
- 错误码：`protoUnsupported`、`notPaired`、`badRequest`、`busy`。

## 4. 配对（M3.2）

配对只在电脑端打开"添加设备"窗口时可用（设置窗口或托盘菜单）。窗口打开时生成一组**一次性**凭据，5 分钟后过期，配对成功一次即作废：
- 128 位随机密钥（放进二维码）；
- 6 位数字配对码（二维码用不了时手动输入）。

配对成功后，主机把客户端证书记入已配对列表（默认**受信任**：能看到二维码或配对码，说明用户就在电脑前），客户端把主机证书指纹固定下来，之后只认这个指纹。

### 4.1 扫码

二维码内容是一个 URI：

```
aside://pair?v=1&id=<主机ID>&n=<电脑名>&a=<IP,IP>&p=<端口>&fp=<主机证书指纹>&k=<密钥 base64url>
```

1. 客户端用二维码里的 `fp` 固定主机证书，连接 `a`/`p`（直接连，不依赖 mDNS）。
2. 握手（§3）后发 `pairQr`，附上证明 `proof = HMAC-SHA256(k, "aside-pair-qr-v1" ‖ 客户端证书指纹 ‖ 主机证书指纹)`（指纹为 64 位十六进制字符串）。
3. 主机校验通过回 `paired`；否则回 `error`（`badSecret` / `pairingClosed`）。

二维码由用户亲眼看到，所以指纹不需要另外确认；证明里绑定了双方证书，中间人无法转发。

### 4.2 6 位配对码（SPAKE2）

客户端从发现列表里选中电脑后输入配对码。此时主机指纹来自 mDNS（未认证），由 SPAKE2 的密钥确认来保证没有中间人：

1. 客户端 → `pakeStart { msg }`：SPAKE2（Ed25519 群，身份 `aside-client` / `aside-host`，口令 = 6 位码）的 A 消息，base64。
2. 主机 → `pakeReply { msg }`：B 消息。双方得到共享密钥 K。
3. 记 `T = "aside-pake-v1" ‖ 客户端证书指纹 ‖ 主机证书指纹 ‖ msgA ‖ msgB`。
   - 客户端 → `pakeConfirm { mac }`，`mac = HMAC-SHA256(K, "client" ‖ T)`。
   - 主机校验 `mac`：错了回 `error`（`badCode`，消息里带剩余次数），**连续错 5 次配对码作废**，要在电脑上重新生成。
   - 对了回 `paired { mac }`，`mac = HMAC-SHA256(K, "host" ‖ T)`；客户端校验后才保存这台电脑。
4. 抓包得到的只有 SPAKE2 消息，无法离线猜码；每猜一次都必须真的和电脑交互一次。TLS 证书指纹写进了 T，中间人换掉任一方证书都会让确认失败。

### 4.3 消息

```json
{ "t": "pairQr", "proof": "<hex>" }
{ "t": "pakeStart", "msg": "<base64>" }
{ "t": "pakeReply", "msg": "<base64>" }
{ "t": "pakeConfirm", "mac": "<hex>" }
{ "t": "paired", "trusted": true, "mac": "<hex，仅配对码方式>" }
```

新增错误码：`badSecret`、`badCode`、`pairingClosed`。

## 5. 会话中改参数（M3.3 起，草案）

会话跑在控制连接上，参数改动不断开连接：

- **输入相关**（仅观看、触控板速度、笔光标）：立即生效。平板改"仅观看"发 `{ "t": "options", "viewOnly": true }`；电脑端改设置由 daemon 推给会话进程（已实现，会话进程 stdin 的 `{"cmd":"input",…}`）。电脑端开"禁用输入"时主机发 `{ "t": "options", "inputBlocked": true }`，平板锁定"仅观看"。
- **分辨率 / 帧率 / 码率**：平板发 `{ "t": "stream", "width": …, "height": …, "fps": …, "bitrateKbps": … }`；主机重建编码器（必要时先给虚拟显示器加这个模式），回 `{ "t": "streamChanged", … }` 后从 IDR 帧开始发新参数的视频。平板收到后重建解码器，期间保留最后一帧画面。Windows 里改了虚拟显示器的分辨率时，主机同样按新尺寸重建编码器并发 `streamChanged`。
