<h1 align="center"><img src="VXES/app_tray_gray.png" width="56" alt="VXE 图标" align="absmiddle" /> VXE</h1>
<p align="center">
  查看 Windows 已连接设备电量的托盘工具，支持无线鼠标、键盘、耳机与手柄。<br />
  通过 HID 2.4G、蓝牙系统属性与 XInput 读取，所有解析在本机完成，不联网、无遥测。
</p>

<p align="center">
  <img src="VXES/1.png" width="778" alt="主面板总览（弧形焦点画廊）" />
</p>

主面板以弧形焦点画廊汇总设备电量与连接状态：自动轮播、可拖动、可切换方向，焦点卡片放大读出电量；未配图片的卡片以闪电扩散环提示。也可通过托盘悬停卡和左键预览小窗快速查看。

资源占用（Windows 10、3 台含照片设备配置短测；GPUI 原生渲染、无 WebView，VXE 单进程）：主面板打开稳态约 **38 MiB**（任务管理器「内存」列，即专用工作集），私有提交约 **98 MiB**；关窗释放显卡后托盘空闲约 **5.3 MiB**（专用工作集）／私有提交约 **21 MiB**。实际占用会随设备数、图片、缩放变化。

---

<p align="center">
  <img src="VXES/overview-hover-preview.png" alt="主面板总览、左键预览小窗与托盘悬停卡" />
</p>

<p align="center">主面板总览、左键预览小窗与托盘悬停卡</p>

## 主要功能

<p align="center">
  <img src="VXES/screens-2x2.png" alt="总览、设备、设置与添加设备（2×2）" />
</p>

| 模块 | 说明 |
|---|---|
| 托盘常驻 | 托盘图标按电量在绿 / 黄 / 红三档间取色，每 5% 填充一级，取值口径可选平均值 / 指定设备 / 最低电量；样式可选闪电 / 圆环 / 电池，低电量时按当前样式红色闪烁，没有可读设备时显示蓝色满格 |
| 三种查看方式 | 托盘悬停卡、左键预览小窗（最多 3 台）、主面板弧形焦点画廊（自动轮播 / 拖动 / 方向切换） |
| 焦点画廊 | 弧形排布、焦点放大读出；未配图片的卡片显示闪电扩散环；悬停暂停轮播 |
| 设备管理 | 手动扫描添加、协议与型号选择、接收器实例绑定、试读验证、命名 / 图标 / 竖排文字、拖拽排序、重复添加拦截；支持多台勾选批量添加，每台单独记住所选型号；出厂设备列表为空 |
| 卡片设置 | 每设备独立：图片大小 / 位置 / 旋转 / 投影 / 光晕、显示字段、竖排文字、三档电量配色（跟随全局或单独覆盖） |
| 协议库 | 内置 191 条厂商协议、80 个品牌分组、653 个唯一 VID:PID；支持外置 JSON 覆盖与未知 HID 自动探测 |
| 低电量提醒 | 约 6 秒成就式弹窗 + 提示音，或托盘图标红色闪烁，或两者同时；可设重复提醒间隔 |
| 界面与主题 | 实物照片卡片 / 焦点画廊两种总览；浅色 / 深色、跟随系统或定时切换 |
| 便携与隐私 | 单文件便携 exe，首次运行在 exe 同级生成空设备配置；配置、图片均跟随 exe，数据不出本机 |
| 按需加载 | 托盘空闲不保留显卡上下文；窗口按需创建，隐藏约 5 秒后释放；无 WebView、无后台浏览器进程 |

其他细节：开机自启、全局快捷键、电量刷新间隔可调（默认 120 秒）、各窗口独立缩放；设置页可打开配置目录或恢复默认设置（设备列表保留）。

<p align="center">
  <img src="VXES/tray-bolt-states.png" alt="托盘图标三种样式、六档电量、闪烁 / 无读数与低电量弹窗" />
</p>

托盘图标可选闪电 / 圆环 / 电池三种样式，按电量在红 / 黄 / 绿三档间变色并按 5% 填充；无读数时显示蓝色满格，低电量时按当前样式红色闪烁。

## 支持设备（持续更新）

<details>
<summary><b>展开查看支持的品牌与型号</b></summary>

电量来源分三类：

1. **HID 2.4G 厂商协议**：内置 191 条协议，覆盖鼠标、键盘、耳机与手柄接收器。
2. **蓝牙系统电量**：Windows 能为已配对蓝牙设备提供电量属性时直接读取，无需厂商协议；另含 GATT 电池服务、BLE 广播与蓝牙 RFCOMM 分路电量。
3. **XInput 手柄**：最多 4 个槽位，原生四档电量映射为 5 / 20 / 50 / 100%。

### 内置协议覆盖

| 品牌 | 设备型号 | 通信方式 |
|---|---|---|
| 艾泰克 ATK | A87 Pro 键盘<br>V75X 有线键盘<br>Z87 系列键盘<br>A9 Air 大师+ 鼠标<br>A9 PRO MAX 8K 鼠标<br>A9 Ultimate 鼠标<br>F1 Pro Max 鼠标<br>F1 Ultimate 鼠标<br>F1 V3 鼠标<br>Zero 鼠标<br>N9V2 ULTIMATE 耳机 | HID 写读 |
| 奥丁（俗称）Glorious | Model O/D 无线鼠标<br>奥丁 Glorious Model O 2 / D 2 PRO 鼠标 | HID Feature 写读 |
| 八位堂 8BitDo | 手柄 | 被动监听 |
| 北通 BETOP | KP20D / KP40D / KP50 / KP70 手柄<br>KP40D 手柄<br>T9 手柄 | HID 写读；被动监听 |
| 寸渊影弑 DARKRIM | SHADOW 耳机 | HID 写读 |
| 达尔优 DAREU | A950 / A950 AIR V2 鼠标（2.4G 260D:1074 / 有线 260D:1084；蓝牙 25A7:FA6C 走系统估算电量） | HID 写读 |
| 达摩鲨 Darmoshark | M3 / M3S 鼠标（Telink） | HID Feature 写读 |
| 多彩 / 英菲克 | 2.4G 鼠标<br>英菲克 Inphic IN9 鼠标 | HID Feature 写读；被动监听 |
| 多彩 DELUX | GH8K / M900 Ultra 2.4G 鼠标 | HID 写读 |
| 恩杰 NZXT | Lift Elite 无线鼠标 | HID 写读 |
| 飞智 Flydigi | APEX5 手柄<br>Vader 4 Pro 手柄<br>八爪鱼5 / 黑武士5 Pro / APEX 6 手柄<br>新架构手柄 | HID 写读 |
| 盖世小鸡 GameSir | G7 Pro / 旋风2 手柄<br>G7 Pro 8K / 其它版本手柄<br>Nova / Nova Vision 手柄 | HID 写读 |
| 高斯 GANSS | GS3104T-Pro 键盘 | HID 写读 |
| 海盗船 Corsair | Virtuoso / Void v2 / HS80 Max / Dark Core（Bragi 协议）<br>Void / HS70 / HS80 耳机（老协议） | HID 写读 |
| 黑爵 AJAZZ | AK820 Max Plus / XY 键盘<br>AK870 键盘 | HID 写读；HID Feature 写读 |
| 华硕 ROG | Omni AZOTH 系列键盘<br>HARPE 鼠标<br>KERIS 鼠标<br>Keris AimPoint 等直连鼠标<br>SPEEDNOVA 8K 鼠标<br>Cetra SpeedNova 耳机<br>PELTA / DELTA II 耳机 | HID 写读 |
| 极度未知 HyperX | Pulsefire Haste 2 无线鼠标<br>Cloud Alpha 2 耳机<br>Cloud Alpha Wireless 耳机<br>Cloud Flight 2 耳机<br>Cloud Flight PlayStation 版耳机<br>Cloud Flight 耳机（HP 接收器）<br>Cloud Flight 耳机（旧接收器）<br>Cloud Flight 耳机（新接收器）<br>Cloud II Core Wireless 耳机<br>Cloud II Wireless 耳机<br>Cloud III S / Cloud Stinger 3 耳机<br>Cloud III Wireless 耳机<br>Cloud Stinger Core Wireless 耳机 | HID 写读；HID Feature 写读；被动监听 |
| 京东京造 | 京东京造无线鼠标（Keychron Link-KM 代工） | HID 写读 |
| 渴创 Keychron | 8K 接收器鼠标<br>M1/M2/M3/M6/M7 鼠标<br>M4 鼠标<br>Link-KM / JZ 接收器鼠标 | HID 写读；HID Feature 写读 |
| 酷冷至尊 Cooler Master | MM712 鼠标 | HID 写读 |
| 莱奥伯格 LEOBOG | Hi75c Pro 键盘<br>HI98PRO 键盘 | HID 写读 |
| 兰族 LAMZU | Inca 鼠标<br>Maya X 鼠标 | HID Feature 写读 |
| 狼途 Langtu | M8LED PRO 鼠标 | HID Feature 写读 |
| 狼蛛 AULA | F108 Pro 键盘<br>F75 / F87 Pro 键盘<br>F99 Pro 键盘<br>HERO 68 Air 键盘<br>L9 Ultra 鼠标<br>SC580SE 鼠标<br>昆仑 X5 鼠标<br>G9 耳机 | HID 写读；被动监听 |
| 雷柏 Rapoo | MT560 鼠标<br>VT 系列（一代 7B / 二代 19B）鼠标<br>VT3 Pro（旧协议）鼠标 | 被动监听 |
| 雷蛇 Razer | BlackShark V2 Pro 2023 耳机<br>BlackShark V3 / V3 Pro / V3X 耳机<br>Viper / DeathAdder / Basilisk V3 Pro 无线鼠标（90 字节 Feature，含充电）<br>无线键盘（90 字节 Feature） | HID 写读；HID Feature 写读 |
| 联想 Lenovo | 拯救者 Legion M6X S / SE / L 鼠标<br>Legion M6X Pro 鼠标<br>Legion M6X Pro 8K 鼠标<br>无线 VoIP 耳机 | HID 写读；HID Feature 写读 |
| 雷神 THUNDEROBOT | ML903 NearLink Se 鼠标 | HID 写读 |
| 凌豹 Lingbao | K98 键盘<br>M1 Pro 鼠标<br>M5PRO Max 鼠标 | HID 写读；HID Feature 写读；HID Feature（只读） |
| 罗技 Logitech | G325 耳机<br>G533 / G535 / G633 / G933 / G733 / G PRO 系列耳机（电压曲线） | HID 写读；HID++ |
| 迈从 MCHOSE | 41E4 键盘接收器<br>G75 键盘<br>G75 Pro 键盘<br>G87 V2 键盘<br>GX87 键盘<br>K99 键盘<br>Z75S 键盘<br>A5 Pro / AX5 Pro 鼠标（旧驱动）<br>A5 Ultra 鼠标<br>A5 V2 Ultra 鼠标<br>A5 V3 / K7 V2 鼠标（V2 协议 Report 0x4D）<br>A7 V2 Ultra / Pro / AX5 / L7 / M7 鼠标（Feature 0x11）<br>A7 V2 Ultra+ 鼠标（输入报告变体）<br>A7 V3 Pro 鼠标<br>A7 V3 Ultra+ 鼠标<br>Feature 反码通用变体<br>G3 A / G3 V2 / A7e / G7 鼠标（Gmouse 族）<br>G7 鼠标<br>G98 V3 鼠标<br>HUB native 无线（13 4A 帧）<br>HUB native 有线（Feature 06 87）<br>K7 Ultra 鼠标<br>L7 Pro 鼠标<br>V7 Pro 鼠标<br>旧 A7 鼠标<br>R9 耳机<br>V9 Pro 2 耳机<br>V9 Turbo 耳机<br>V9 Turbo+ 耳机<br>X9 耳机 | HID 写读；HID Feature 写读；被动监听 |
| 漫步者 HECATE | G3M Pro 鼠标<br>G4 MAX / G5 Max 鼠标<br>G5M Pro 鼠标 | HID 写读 |
| 魅谷 IMECOO | P1 鼠标 | HID 写读 |
| 墨将 MOJHON | 烈风2 GALE2 手柄 | HID 写读 |
| 怒喵 Angry Miao | AM Infinity .97 / 8K 鼠标 | HID 写读 |
| 派世 Pulsar | Link 8K 鼠标<br>X2 鼠标 | HID 写读 |
| 前行者 EWEADN | X87 / X87 Pro 键盘<br>S9 鼠标<br>S9 PRO 8K 鼠标 | HID 写读；HID Feature 写读 |
| 任天堂 Nintendo | Switch Pro 手柄 | 被动监听 |
| 容源 Rongyuan | 2.4G 键盘接收器<br>2.4G 键盘接收器（扩展 PID） | HID Feature 写读 |
| 赛洛斯 Scyrox | 8K 鼠标 | HID 写读 |
| 赛睿 SteelSeries | Aerox / Prime 无线鼠标<br>Arctis 1 耳机<br>Arctis 7 耳机<br>Arctis 7+ 耳机<br>Arctis GameBuds 耳机<br>Arctis Nova 3P / 3X 耳机<br>Arctis Nova 5 耳机<br>Arctis Nova 7 耳机<br>Arctis Nova Pro Wireless 耳机 | HID 写读 |
| 水月雨 MOONDROP | GM01 Pro 耳机 | HID 写读 |
| 索尼 Sony | INZONE H5 耳机<br>INZONE H9 II 耳机<br>PULSE 3D / Gold / Platinum 耳机<br>DualSense / DualSense Edge 手柄（USB）<br>DualShock 4 手柄（USB） | HID 写读；被动监听 |
| 钛度 TAIDU | HJSDZHI S1-V2 鼠标<br>TSG809 鼠标 | HID 写读 |
| 瓦尔基里 Valkyrie | VK M1 PRO / M2 / M3 / M5 PRO 鼠标 | HID Feature 写读 |
| 外星人 Alienware | AW920H 耳机 | HID Feature 写读 |
| 万灵竞记 WLmouse | Beast X 鼠标 | HID Feature 写读 |
| 威界 VXE | MAD R 鼠标<br>MAD R Major Plus 鼠标<br>R1 鼠标<br>R1 Pro Max 鼠标<br>R1 SE+ 鼠标<br>V3 NK 鼠标 | HID 写读 |
| 微星 MSI | VERSA 300 Elite 无线鼠标<br>Clutch GM31 轻量无线鼠标 | HID 写读 |
| 西伯利亚 XIBERIA | T7 / T7 GT 耳机 | HID 写读 |
| 因科特 Incott | G23 / G24 / Zero 鼠标 | HID Feature 写读 |
| 樱桃 CHERRY | MX 2.0S WL Pro 键盘<br>PIXIU75 键盘<br>MX 3.0S / MX 8.3 / MX-LP 2.1 无线键盘 | HID 写读；HID Feature 写读 |
| 游狼 G-Wolves | 旧协议无线鼠标<br>新协议无线鼠标 | HID Feature 写读 |
| 卓威 ZOWIE | DW 无线鼠标<br>EC-CW 鼠标 | HID 写读 |
| CompX 公版 | Pulsar Xlite V3 鼠标<br>LAMZU Atlantis 4K 鼠标<br>Zaopin ZPW MAX 8K 鼠标<br>GravaStar Mercury X / M1 Pro 鼠标<br>红龙 M916 / M913 / M915 鼠标<br>黑爵 AJ199 4K / AJ179 V2 鼠标<br>洛斐 Hypace 鼠标<br>攻击鲨 R11 Ultra 鼠标<br>Dark Project ME5 / Novus / Nexus 鼠标<br>HATOR Quasar 3 / Pulsar 3 鼠标<br>达尔优 A950 Pro / CM610 / AE6 鼠标<br>海盗船 Sabre V2 Pro 鼠标<br>VGN 蜻蜓 3 MasterGT / F2 Turbo / Y2 系列鼠标<br>ATK A9 Air+ / X1 Ultimate / A9 NB Ultra 鼠标<br>CHERRY XTRFY 无线鼠标<br>Pwnage Symm 3 / ENDORFY LIV 鼠标 | HID 写读 |
| 0x83 通用 | 特征报告通用帧（中颖 / 万灵 / 兰族 / 游狼 / 迈从贴牌） | HID Feature 写读 |
| AKG | N9 Hybrid 耳机 | HID 写读 |
| Amazon | Luna 手柄 | 被动监听 |
| ASTRO | A50 Gen 5 / A50 X 耳机<br>A50 Gen 3 / Gen 4 / A20 耳机 | HID 写读 |
| Audeze | Maxwell / Maxwell 2 耳机 | HID 写读 |
| CROCIRIS | X7 8K 鼠标 | HID 写读 |
| Endgame Gear | OP1w / XM2w 4K(v2) 鼠标 | HID Feature 写读 |
| EPOS | H3PRO Hybrid 耳机 | HID Feature 写读 |
| FIFINE | HT6 耳机 | HID 写读 |
| Evision 方案 | 2.4G 键盘（WOB Rainy75 / Wave75 / 多彩 M618XSD 等） | HID 写读 |
| Hitscan | Hyperlight 鼠标<br>Hyperlight X / N 鼠标 | HID 写读；HID Feature 写读 |
| Jabra | Link 390 / Evolve 无线耳机 | HID 写读 |
| JBL | Quantum 910 / TWS / 350 耳机<br>Quantum 800 / 810 / 610 / 360 耳机 | 被动监听；HID Feature 读 |
| Kysona | M600 鼠标 | HID 写读 |
| Lofree | Flow Lite84 / Hyzen 键盘 | HID 写读 |
| Ninjutso | Sora V2 鼠标 | HID Feature 写读 |
| NVIDIA | SHIELD 手柄 | HID 写读 |
| SONiX 方案 | 2.4G 键盘（RK R75 Pro / 狼蛛 F87ProV2D / AJAZZ MK87PRO 等） | HID 写读 |
| Steam | Controller（2015 接收器）手柄<br>Controller（2026 Puck）手柄 | 被动监听 |
| VAXEE | VAXEE / ZYGEN 鼠标 | HID 写读 |
| VGN | V98 Pro 键盘<br>北影 2.4G 键盘<br>F1 V2 Pro Max 鼠标<br>F1 V5 Ultra 鼠标<br>F2 V2 Ultra 鼠标<br>Y2 鼠标<br>Y2 V2 Pro Max 鼠标<br>大师三 鼠标<br>蜻蜓 3 Pro Max 鼠标<br>蜻蜓 3 Ultra 鼠标<br>蜻蜓 Dragonfly3 SE 鼠标<br>蜻蜓 3 Pro 鼠标<br>蜻蜓 F1 Moba 鼠标<br>蜻蜓 F1 Pro 4K 鼠标<br>蜻蜓 F1 Pro 有线鼠标<br>蜻蜓 F1 SE 鼠标<br>蜻蜓 F1 V2 Extreme 鼠标<br>蜻蜓 F1 V5 Turbo+ 鼠标<br>蜻蜓 F2 Pro Max 鼠标<br>蜻蜓 F2 Ultra+ 鼠标<br>蜻蜓 F2 大师+ 鼠标<br>Falcon 3 Extreme 鼠标<br>蜻蜓 King 鼠标 | HID 写读；HID Feature 写读 |
| WOB | Rainy 75 键盘 | HID 写读 |
| Zaopin | Z2 Mini 鼠标 | HID 写读 |

部分键盘与鼠标共用公版接收器 VID/PID，软件会先读取会话 ACK 型号码，再选择对应协议。扫描不到时可使用「自动探测」逐个尝试协议模板，命中后生成外置协议 JSON。

达尔优 A950 三模在 VXE 中按配置条目/实例分别读取：2.4G（260D:1074）与有线（260D:1084）走 FF02 写 Feature + FF01 读中断 IN 的 17 字节协议；蓝牙（25A7:FA6C）无厂商 HID 集合，仅读 Windows BLE 缓存电量（估算、无充电位）。不跨链路自动去重，多链路并存时如需只保留一条，请只添加对应条目。

</details>

## 项目参考

| 项目 | 参考内容 |
|---|---|
| [atk-battery-tray](https://github.com/su1073033508-ops/atk-battery-tray) | 项目灵感来源：托盘常驻、快速查看无线设备电量的产品方向 |
| [XBatteryStatus](https://github.com/JinShichang/XBatteryStatus) | 低电量通知参考：提醒弹窗的出现时机、视觉层次与电量呈现方式 |
