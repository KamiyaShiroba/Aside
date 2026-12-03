# M1 计划：兼容 Moonlight 的主机端

> 对应设计文档 §5.1（阶段一）和 §13 M1
> 验收标准：官方 Moonlight 安卓客户端能发现主机、配对、看到画面，并能用键鼠操作。

M1 内容多，拆成 5 个小阶段。每个阶段都用 Moonlight 安卓客户端实际验证后，再进入下一个。

| 阶段 | 内容 | 验证方式 |
|---|---|---|
| **M1.1 发现与配对** ✅ 2026-12-03 已用 Moonlight 安卓客户端验证 | mDNS 广播；HTTP/HTTPS 服务（`/serverinfo`、`/pair`、`/unpair`）；服务器证书生成和持久化；PIN 配对的 5 个步骤；已配对客户端列表 | Moonlight 自动发现电脑，输入 PIN 后显示"已配对" |
| **M1.2 应用列表与启动** ✅ 2026-12-03 | `/applist`（只有一个"桌面"）、`/launch`、`/resume`、`/cancel`；会话参数（分辨率、帧率、密钥） | Moonlight 能看到"桌面"，点击后进入连接流程 |
| **M1.3 RTSP 握手** ✅ 2026-12-03 已用 Moonlight 安卓客户端验证（平板要求 1080p60 HEVC 16 Mbps，csc=2 即 BT.709 有限范围） | RTSP over TCP 48010：OPTIONS、DESCRIBE、SETUP（音频、视频、控制）、ANNOUNCE、PLAY；解析客户端参数 | Moonlight 走完握手，开始等待视频 |
| **M1.4 视频** ✅ 2026-12-03 平板上看到画面（含最小控制通道：ENet + AES-GCM、IDR 请求、正常结束消息） | 把 M0 的采集和编码链路接进来；RTP 分片、Reed-Solomon FEC、视频包头；响应关键帧请求；SDR 色彩标记（BT.709，全范围） | 平板上看到电脑画面 |
| **M1.5 控制与输入** ✅ 2026-12-03 键盘、鼠标、手写笔已用平板验证（Moonlight 安卓版不发原生手指触控，原生多点触控待 M3 验证）；修复：合成指针坐标需相对虚拟桌面原点、悬停的笔超时释放 | ENet 控制通道（AES-GCM 加密）；心跳、丢包统计、IDR 请求；键盘和鼠标注入 | 能在平板上操作电脑 |

音频不在 M1 范围内（设计文档里音频默认关闭，§9.9）。如果 Moonlight 要求音频流才能正常工作，就先发静音流。[待验证]

## 代码结构

```
host/
├─ crates/
│  └─ aside-proto/        GameStream 兼容层：nvhttp（发现、配对、应用列表）、RTSP、视频打包、控制通道
└─ apps/
   └─ aside-devhost/      M1 开发用主机程序：命令行运行，PIN 在控制台输入
```

采集和编码先直接复用 `tools/m0-bench` 里的代码，到 M1.4 再整理成 `aside-capture` / `aside-encode`。

## 依赖选择

| 用途 | crate |
|---|---|
| 异步运行时 | `tokio` |
| HTTP 服务 | `hyper` 1.x + `hyper-util` |
| TLS（要求客户端证书） | `rustls` + `tokio-rustls` |
| 证书生成 | `rcgen`（RSA 2048 密钥由 `rsa` 生成） |
| 证书解析 | `x509-parser` |
| 加密 | `aes`（ECB）、`sha2`、`rsa`（PKCS#1 v1.5 + SHA-256） |
| mDNS | `mdns-sd` |

## 参考

- Sunshine：`src/nvhttp.cpp`、`src/crypto.cpp`、`src/rtsp.cpp`、`src/stream.cpp`
- moonlight-common-c：客户端协议实现
- moonlight-android：`PairingManager.java`、`NvHTTP.java`
- Aside 是 GPL-3.0，可以直接参考和移植 Sunshine 的实现。
