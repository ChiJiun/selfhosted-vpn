# Dual-Stack Self-Hosted VPN Gateway (VLESS-Reality + Hysteria 2)

適用於任何 Ubuntu / Debian Linux 伺服器（ARM64 / AMD64 皆可，如 Oracle Cloud、AWS Lightsail/EC2、GCP、Vultr 等，不限機房地區）的輕量級、抗封鎖與高丟包優化雙協定私人 VPN 閘道器自動化部署腳本。

本專案整合開源核心 [XTLS/Xray-core](https://github.com/XTLS/Xray-core) 的最新雙協定架構，無需依賴外部資料庫或重型網頁管理面板：
* **日常主力（TCP）：`VLESS + XTLS-Vision + Reality`** — 借用真實網站（預設 `learn.microsoft.com`）的 TLS 1.3 指紋偽裝，無需購買網域與申請憑證，並可穿透封鎖 UDP 的校園網路或企業防火牆。
* **晚高峰抗丟包備援（UDP/QUIC）：`Hysteria 2`** — 基於 QUIC 與 BBR 擁塞控制演算法（透過 Xray `finalmask.quicParams` 配置），專治跨境海纜在晚高峰時段的高丟包與高延遲問題。
* **Linux 核心網路優化：** 自動啟用 `tcp_congestion_control = bbr`、`default_qdisc = fq` 及 `16MB` UDP 收發緩衝區（`rmem_max` / `wmem_max`）。

---

## 專案結構

```text
.
├── install.sh              # 自動偵測架構下載最新 Xray、生成隨機密鑰/自簽憑證與本機設定檔
├── config.example.json     # 雙協定設定檔範本（不含任何私鑰或個人 IP）
├── enable-root-setup.sh    # 系統級初始化腳本（開啟 BBR、放行本機防火牆、註冊 systemd 服務）
├── rotate-key.sh           # 一鍵換發全新 UUID / ShortID / Hysteria 2 密碼並重啟服務
├── .gitignore              # 嚴格排除 config.json、certs/、client-link.txt 與執行檔
└── README.md               # 部署與用戶端使用指南
```

> **安全性設計：** 執行 `install.sh` 後產生的 `config.json`、`certs/`、`client-link.txt` 與 `.env.local` 均已列入 `.gitignore` 並設為 `600` 權限，不會被意外提交至 Git 倉庫。

---

## 快速部署教學

### 步驟 1：複製專案並執行初始化安裝

```bash
git clone <你的倉庫網址>
cd <專案資料夾名稱>
chmod +x install.sh enable-root-setup.sh rotate-key.sh
./install.sh
```

**進階自訂參數（選用）：** 若你的 `443` 埠未被其他網頁服務佔用，或想自訂節點名稱與偽裝域名，可在執行 `install.sh` 時直接透過環境變數指定：

```bash
VPN_PORT=443 REALITY_SNI=learn.microsoft.com NODE_PREFIX=My-VPS ./install.sh
```

`install.sh` 會自動完成以下工作：
1. 偵測系統架構（`arm64` 或 `amd64`）並從官方 GitHub Release 下載最新版 `Xray-core`。
2. 自動產生專屬 `UUID`、`X25519` 金鑰對、`ShortID`、`Hysteria 2` 驗證密碼與自簽 ECDSA TLS 憑證。
3. 自動偵測伺服器公網 IP，生成本機 `config.json` 與可直接匯入用戶端的 `client-link.txt`。

### 步驟 2：套用核心加速並註冊開機自啟服務

```bash
./enable-root-setup.sh
```

此腳本需要 `sudo` 權限，會自動寫入 `/etc/sysctl.d/99-vpn-bbr.conf` 開啟 TCP BBR、放行本機 `ufw` / `iptables` 的 `TCP` 與 `UDP` 連接埠，並註冊 `xray-gateway.service` 常駐服務。

### 步驟 3：在雲端服務商後台放行防火牆規則

請前往你的 VPS 控制台（例如 Oracle Cloud Security Lists、AWS Security Groups 或 GCP VPC 防火牆），開放對應連接埠（預設 `8443`）的傳入流量：

| 來源 CIDR | IP 協定 | 目的地連接埠 | 用途 |
| :--- | :--- | :--- | :--- |
| `0.0.0.0/0` | `TCP` | `8443`（或自訂埠） | VLESS + Reality 主力通道 |
| `0.0.0.0/0` | `UDP` | `8443`（或自訂埠） | Hysteria 2 晚高峰防丟包備援 |

---

## 用戶端設定與日常維運

### 1. 推薦開源 / 主流用戶端
所有主流代理軟體皆支援標準 `vless://` 與 `hysteria2://` 連結格式，複製 `client-link.txt` 內容即可直接匯入：
* **Windows / macOS：** [Clash Verge Rev](https://github.com/clash-verge-rev/clash-verge-rev) 或 [v2rayN](https://github.com/2dust/v2rayN)
* **Android：** [v2rayNG](https://github.com/2dust/v2rayNG) 或 [Hiddify](https://github.com/hiddify/hiddify-app)
* **iOS：** Shadowrocket 或 [Hiddify](https://github.com/hiddify/hiddify-app)

### 2. 分流建議
匯入節點後，建議在用戶端開啟 **「繞過區域網路與中國大陸（Bypass LAN & Mainland）」** 路由規則，確保本地內網、通訊軟體與本地服務直連不繞路，僅跨國流量經過 VPN 閘道器。

### 3. 一鍵輪換密鑰（收回分享權限）
若曾將測試連結暫時分享給他人，測試完畢後執行以下指令即可立即作廢舊密鑰並產生全新專屬連結：

```bash
./rotate-key.sh
```

---

## 致謝

* 代理核心與傳輸協定由 [XTLS/Xray-core](https://github.com/XTLS/Xray-core) 提供。
