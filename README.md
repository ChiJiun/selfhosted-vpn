# Self-Hosted Dual-Core VPN Gateway & Web Dashboard

適用於任何 Ubuntu / Debian Linux 伺服器（ARM64 / AMD64 皆可，如 Oracle Cloud、AWS、GCP、Vultr 等，不限機房地區）的輕量級、抗封鎖、抗高丟包**雙核心私人 VPN 閘道器與網頁管理後台**。

本專案同時整合開源雙引擎 **[XTLS/Xray-core](https://github.com/XTLS/Xray-core)** 與 **[SagerNet/sing-box](https://github.com/SagerNet/sing-box)**，並內建**零第三方套件依賴的 Rust / Python 雙後端網頁控制面板與動態訂閱伺服器**（Rust 靜態執行檔僅佔 **~3–5 MB** 記憶體，特別適合 512 MB / 1 GB 記憶體的小型 VPS）：

* **雙核心五通道架構（互不搶埠、同時在線）：**
  * **`Xray-core` 引擎（預設 `8443` 埠）：**
    1. `VLESS + XTLS-Vision + Reality`（`TCP 8443`）：偽裝成真實網站（預設 `learn.microsoft.com`）的 TLS 1.3 流量，無需購買網域與憑證，可穿透封鎖 UDP 的校園網與企業防火牆。
    2. `Hysteria 2`（`UDP 8443`）：基於 QUIC 與 BBR 擁塞控制，專治跨境海纜在晚高峰時段的嚴重丟包。
  * **`sing-box` 引擎（預設 `9443` / `9444` 埠）：**
    3. `VLESS + XTLS-Vision + Reality`（`TCP 9443`）：獨立備援 Reality 通道。
    4. `Hysteria 2`（`UDP 9443`）：獨立備援 QUIC 高丟包加速通道。
    5. `AnyTLS`（`TCP 9444`）：新一代動態填充與時序混淆協定，消除「TLS 嵌套 TLS」指紋特徵。
* **自研超低記憶體網頁後台與統一訂閱伺服器（`panel-rs/` + `panel/`）：**
  * **Rust 零依賴主後端（`panel-rs/src/main.rs`）：** 僅使用 Rust 標準函式庫撰寫，編譯時透過 `include_str!` 內嵌前端網頁，輸出單一靜態 `musl` 二進位檔（GitHub Actions 自動交叉編譯 `linux-arm64` 與 `linux-amd64` Release），運行僅佔 ~3–5 MB 記憶體；另有純 Python 3 標準函式庫版（`panel/server.py`）作為無縫後備。
  * 內建純前端離線 QR Code 生成器，支援一鍵切換並輸出 **通用 Base64**、**Clash Verge / Mihomo YAML** 與 **sing-box / Hiddify JSON** 三種訂閱格式，自動內建自動測速故障切換（`url-test`）與中國大陸 / `*.edu.cn` 直連分流規則。
  * 支援網頁端即時狀態監控（BBR、記憶體、監聽連接埠）、重啟核心服務，以及一鍵輪換雙核心所有密鑰。
* **Linux 核心網路調校：** 自動開啟 `tcp_congestion_control = bbr`、`default_qdisc = fq` 及 `16MB` UDP 收發緩衝區（`rmem_max` / `wmem_max`）。

---

## 專案結構

```text
selfhosted-vpn/
├── install.sh                    # 自動偵測架構下載 Xray、sing-box 與預編譯 Rust 面板，生成隨機密鑰與設定檔
├── enable-root-setup.sh          # 系統級初始化腳本（開啟 BBR、放行防火牆、註冊三個 systemd 服務）
├── rotate-key.sh                 # 一鍵換發雙核心全新 UUID / ShortID / Hysteria 2 / AnyTLS 密碼
├── config.example.json           # Xray-core 雙協定設定檔範本
├── singbox.example.json          # sing-box 三協定設定檔範本
├── panel-rs/                     # 零依賴純 Rust 控制面板原始碼（編譯為單一靜態 musl 執行檔）
│   ├── Cargo.toml
│   ├── build.sh                  # 本機編譯腳本（若伺服器已安裝 cargo 可直接編譯）
│   └── src/main.rs
├── panel/
│   ├── index.html                # 深色模式儀表板前端（共用 UI，含純 JS 離線 QR Code 生成器）
│   └── server.py                 # 零依賴 Python 3 後備後端（免編譯開箱即用）
├── docs/workflows/release.yml # GitHub Actions 自動交叉編譯 linux-arm64 / linux-amd64 執行檔
├── .gitignore                    # 嚴格排除 config.json、singbox.json、certs/、.env.local 與執行檔
└── README.md                     # 部署與使用指南
```

> **安全性設計：** 執行 `install.sh` 後產生的 `config.json`、`singbox.json`、`certs/`、`client-link.txt` 與 `.env.local` 均已列入 `.gitignore` 並設為 `600` 權限，絕不會被提交至 Git 倉庫；網頁管理後台預設僅監聽本機 `127.0.0.1:8090`，不直接裸露於公網。

---

## 快速部署教學

### 步驟 1：複製專案並執行初始化安裝

```bash
git clone https://github.com/ChiJiun/selfhosted-vpn.git
cd selfhosted-vpn
chmod +x install.sh enable-root-setup.sh rotate-key.sh
./install.sh
```

`install.sh` 會優先從 GitHub Releases 下載對應架構的預編譯 Rust 執行檔 `bin/vpn-panel`（佔用記憶體 < 5 MB）；若下載失敗則自動改用 `panel/server.py` 運行，無需在伺服器安裝編譯環境。

**進階自訂參數（選用）：** 可透過環境變數自訂連接埠、偽裝域名、節點前綴或面板監聽位址：

```bash
VPN_PORT=8443 SB_PORT=9443 ANYTLS_PORT=9444 NODE_PREFIX=My-VPS ./install.sh
```

### 步驟 2：套用核心網路優化並啟動常駐服務

```bash
./enable-root-setup.sh
```

此腳本需要 `sudo` 權限，會自動完成：
1. 寫入 `/etc/sysctl.d/99-vpn-bbr.conf` 啟用 TCP BBR 與 16MB UDP 緩衝區。
2. 放行本機防火牆（`ufw` / `iptables`）對應連接埠。
3. 註冊並啟動 `xray-gateway.service`、`singbox-gateway.service` 與 `vpn-panel.service` 開機自啟。

### 步驟 3：在雲端服務商控制台放行防火牆規則

請前往你的 VPS 控制台（例如 Oracle Cloud Security Lists、AWS Security Groups 或 GCP VPC 防火牆），開放以下傳入流量規則：

| 來源 CIDR | IP 協定 | 目的地連接埠 | 對應核心與協定 |
| :--- | :--- | :--- | :--- |
| `0.0.0.0/0` | `TCP` | `8443`（預設） | `Xray-core` — VLESS + Reality |
| `0.0.0.0/0` | `UDP` | `8443`（預設） | `Xray-core` — Hysteria 2 |
| `0.0.0.0/0` | `TCP` | `9443`（預設） | `sing-box` — VLESS + Reality |
| `0.0.0.0/0` | `UDP` | `9443`（預設） | `sing-box` — Hysteria 2 |
| `0.0.0.0/0` | `TCP` | `9444`（預設） | `sing-box` — AnyTLS |

---

## 存取網頁管理後台與用戶端設定

### 1. 安全存取網頁控制面板
基於資安考量，管理後台預設僅綁定在伺服器本機 `127.0.0.1:8090`。推薦透過 SSH 埠轉發在本機瀏覽器安全開啟：

```bash
ssh -N -L 8090:127.0.0.1:8090 <使用者>@<伺服器IP>
```

接著在瀏覽器開啟 `127.0.0.1:8090`，輸入 `.env.local` 中的 `PANEL_PASS` 即可登入，直接掃描 QR Code 匯入所有節點或一鍵輪換密鑰。

*(若希望讓手機直接透過網路更新訂閱連結，可透過 Caddy / Nginx 反向代理 `/sub/` 路徑，或在 `.env.local` 設定 `PANEL_BIND=0.0.0.0` 並放行 `8090` 埠。)*

### 2. 推薦開源 / 主流用戶端
* **Windows / macOS：** [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev) 或 [v2rayN](https://github.com/2dust/v2rayN)
* **Android：** [v2rayNG](https://github.com/2dust/v2rayNG) 或 [Hiddify](https://github.com/hiddify/hiddify-app)
* **iOS：** Shadowrocket 或 [Hiddify](https://github.com/hiddify/hiddify-app)

### 3. 筆電控制端模式（多台節點、訂閱自動容錯）

控制面板與金鑰可以只放在自己的電腦（Linux 或 Windows 的 WSL），VPN 節點只跑 xray／sing-box：

1. **控制端**：`git clone` 本專案後執行 `BINARIES_ONLY=1 ./install.sh`（只下載核心，不產生新金鑰），放入既有的 `config.json`、`singbox.json`、`certs/`、`.env.local`，並在 `.env.local` 加上：
   ```ini
   PANEL_MODE=controller
   SUB_PUBLISH_NODE=tokyo-main          # nodes.json 中負責對外提供訂閱的節點 id
   SUB_PUBLISH_DIR=/var/www/vpn-sub     # 該節點上由 Caddy／Nginx 提供的靜態目錄
   SUB_PUBLIC_BASE=https://sub.example.com
   ```
2. **節點**：`BINARIES_ONLY=1 ./install.sh` 後由控制端 `./sync-nodes.sh` 推送設定，再執行 `NODE_ONLY=1 ./enable-root-setup.sh`（不在節點上跑控制面板）。`nodes.json` 每台節點都設 `"local": false`。
3. **啟動控制面板**：`PANEL_MODE` 等設定寫在 `.env.local` 後執行 `python3 panel/server.py`，瀏覽器開 `http://127.0.0.1:8090`。狀態頁透過 SSH 顯示每台節點；重啟服務會對所有節點執行；換鑰後自動同步到所有節點並重新發佈訂閱。
4. **訂閱網址**：`SUB_PUBLIC_BASE/<SUB_TOKEN>/clash.yaml`、`singbox.json`、`base64.txt`。控制端關機時訂閱仍可更新。換鑰並勾選「重設訂閱 token」時，舊 token 目錄會被刪除。

Clash 訂閱內建 `Auto-Failover`（`fallback`）群組：依 `nodes.json` 的節點順序，同一台節點內 Reality 優先，再 Hysteria 2、AnyTLS；目前節點失效時自動切到下一個。sing-box 訂閱使用 `urltest` 自動避開失效節點。

`sync-nodes.sh` 推送前會把設定檔中「控制端目錄 `/certs/`」開頭的憑證路徑改寫成各節點的 `remote_dir`；若設定檔是從既有 VM 複製來的，請先把其中的憑證路徑改成控制端目錄。任何節點推送或重啟失敗時 `sync-nodes.sh` 會以非 0 結束；控制端模式下換鑰同步失敗時，面板不會發佈新訂閱。

發佈目錄需由反向代理以靜態檔案提供，並讓 `nodes.json` 中該節點的 SSH 使用者可寫入。每個訂閱目錄內含標記檔 `.vpn-sub`，清理舊 token 時只會刪除帶有此標記的目錄。

### 4. 一鍵輪換所有密鑰
執行以下指令（或直接在網頁後台點擊「一鍵輪換所有節點密鑰」），即可立即作廢舊連結並產生全新金鑰：

```bash
./rotate-key.sh
```

---

## 致謝

* 核心代理與傳輸協定由 [XTLS/Xray-core](https://github.com/XTLS/Xray-core) 與 [SagerNet/sing-box](https://github.com/SagerNet/sing-box) 提供。
