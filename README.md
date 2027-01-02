<h1 align="center"><img src="VXES/app_tray_gray.png" width="56" alt="VXE 图标" align="absmiddle" /> VXE</h1>
<p align="center">
  查看 Windows 已连接设备电量的托盘工具，支持无线鼠标、键盘、耳机与手柄。<br />
  可在托盘图标或任务栏系统托盘旁显示电量；通过 HID 2.4G、蓝牙系统属性与 XInput 读取，所有解析在本机完成。无遥测；默认每次启动及按「更新频率」自动检查更新（可设为「从不」关闭），仅检查更新或下载更新时访问 GitHub Releases。
</p>

<p align="center">
  <a href="https://qm.qq.com/q/IizqHLKTuY"><img src="VXES/qq.svg" width="20" alt="QQ 群" align="absmiddle" /> QQ 交流群：1139048031</a>
</p>

<p align="center">
  <img src="VXES/1.png" width="778" alt="主面板总览（焦点画廊）" />
</p>

---

<p align="center">
  <img src="VXES/overview-hover-preview.png" alt="焦点画廊：主面板总览、左键预览小窗与托盘悬停卡" />
</p>

<p align="center">
  <img src="VXES/overview-hover-preview-minimal.png" alt="极简：主面板总览、左键预览小窗与托盘悬停卡" />
</p>

<p align="center">
  <img src="VXES/overview-hover-preview-photo.png" alt="实物卡片：主面板总览、左键预览小窗与托盘悬停卡" />
</p>

<p align="center">主面板总览、左键预览小窗与托盘悬停卡（焦点画廊 / 极简 / 实物卡片）</p>

## 主要功能

<p align="center">
  <img src="VXES/screens-2x2.png" alt="总览、设备、设置与添加设备（2×2）" />
</p>

| 模块 | 说明 |
|---|---|
| 三种界面风格 | **焦点画廊**（默认）：弧形双焦点轮播，自动轮播、可拖动；**极简**：单页总览，无侧栏与壁纸；**实物卡片**：四列照片卡片，可独立设置图片、显示字段与三档「设备颜色」 |
| 柔光波纹刷新 | 刷新时柔光双环从按钮向外扩散，加载中卡片边缘脉冲，数据到达后数值回弹并收束淡出 |
| 任务栏与托盘电量 | 任务栏托盘旁显示数值 / 填充 / 环形三种透明样式（彩色 / 纯白 / 纯黑），可拖动、避让第三方贴片；托盘支持闪电 / 圆环 / 电池图标，低电量红色闪烁或弹窗 + 提示音；「托盘 / 任务栏 / 两者同时」三档联动 |
| 添加设备与测试反馈 | 添加窗口整合搜索、型号选择、试读与「测试反馈」，并提供「设备列表」入口；诊断 / 测试只读、日志写入 exe 同目录，可一键打开反馈收集表；设备页「问题反馈」与设置页「关于」可直接反馈或查看版本 |

资源占用（Windows 10、4 台含照片设备配置短测；GPUI 原生渲染、无 WebView，VXE 单进程）：主面板打开稳态约 **37–40 MiB**（任务管理器「内存」列，即专用工作集），私有提交约 **106 MiB**；关窗释放显卡并回收后托盘空闲约 **3.3 MiB**（专用工作集）／私有提交约 **18 MiB**。实际占用会随设备数、图片、缩放变化。

## 任务栏电量样式

<p align="center">
  <img src="VXES/taskbar-styles.png" alt="任务栏电量样式：数值 / 填充 / 环形 × 彩色 / 纯白 / 纯黑（示意图）" />
</p>

任务栏电量样式贴在主屏 Windows 任务栏系统托盘旁（**设置 → 低电量提醒 → 托盘-任务栏 → 任务栏样式**）：外观可选数值（默认）/ 填充 / 环形三种无底色透明样式，按任务栏 DPI 缩放；颜色可选彩色（默认，跟随设备电量档位色：充足绿 `#4ADE80` / 正常蓝 `#4C8DFF` / 不足红 `#FF6B6B`，充电统一蓝，无读数灰）/ 纯白 / 纯黑，无描影；显示设备可选全部（按电量从低到高，无读数排后）或自选（按已选顺序，可拖拽或 `‹ ›` 调序并移除）。左键按住可沿任务栏拖动并记住位置，自动避让第三方贴片；右键打开与托盘一致的菜单，不抢键盘焦点，任务栏收起或全屏时自动隐藏。「托盘-任务栏」只开任务栏时托盘图标隐藏，闪烁提醒自动降级为弹窗。

## 托盘图标样式

<p align="center">
  <img src="VXES/tray-states.png" alt="托盘图标三种样式、六档电量（绿 / 蓝 / 红三档）、低电量闪烁 / 无读数与低电量弹窗" />
</p>

托盘图标可选闪电 / 圆环 / 电池三种样式，按 5% 档填充，颜色按电量三档（默认 充足绿 `#4ADE80` / 正常蓝 `#4C8DFF` / 不足红 `#FF6B6B`，充电统一蓝，无读数满格蓝）。「托盘图标取值方式」可选设备平均值（默认绿 / 蓝 / 红）/ 自选设备 / 最低电量（后两者跟随对应设备的「设备颜色」）。低电量时按当前样式红色闪烁；「弹窗提醒」或「两者同时」会弹出约 6 秒的成就式弹窗并播放提示音（阈值、重复通知时间可调）。「托盘-任务栏」只开任务栏时托盘图标隐藏，闪烁提醒自动降级为弹窗。

## 添加设备与测试反馈

<p align="center">
  <img src="VXES/add-test-feedback.png" alt="添加设备与测试反馈：选择设备、测试反馈弹层、日志与反馈" />
</p>

1. **选择设备**：打开添加设备窗口，点击「重新扫描」；点击本机设备条目选中并勾选，可多选批量添加。型号自动填入，未识别时从型号选择器按厂家或关键词搜索；顶部「设备列表」可查阅完整设备库。
2. **测试反馈**：选中设备后点「试读」验证；未识别或读数异常时点状态行右侧「测试反馈」，选择普通测试（≤ 3 秒）或全量测试（≤ 30 秒），只读当前设备、不写配置。
3. **日志与反馈**：测试完成后日志写入 exe 同目录（`diag-normal-设备名.txt` / `diag-full-设备名.txt`，上限 1 MB），可点击日志位置打开目录，或一键打开反馈收集表；不自动上传日志。

设备页卡片右上角「诊断并反馈」复用同一套弹层与测试窗口；设备页右上角「问题反馈」与设置页「关于」可直接打开反馈收集表 / 查看版本、检查更新与 GitHub。

## 柔光波纹刷新

<p align="center">
  <img src="VXES/refresh-ripple.png" alt="柔光波纹刷新效果：刷新开始、柔光外扩、覆盖主窗、数据到达" />
</p>

手动或自动刷新时，柔光双环从刷新按钮依次向外扩散，加载期间卡片边缘脉冲高亮；数据到达后电量数字轻微回弹并收束淡出，覆盖主窗三页与预览悬停卡。

## 支持设备（持续更新）

<details>
<summary><b>展开查看支持的品牌与型号</b></summary>

电量来源分三类：

1. **HID 2.4G 厂商协议**：内置 317 条协议、199 个品牌分组、2088 个唯一 VID:PID（含有线 PID），覆盖鼠标、键盘、耳机与手柄接收器。
2. **蓝牙与系统通道**：Windows 蓝牙系统电量、GATT 电池服务（`0x180F`）、BLE 广播（AirPods / 小米 Buds / Fast Pair 等）、蓝牙 RFCOMM 分路电量（Galaxy Buds / Nothing / 索尼 / Soundcore）、罗技 HID++（`0x1004` / `0x1000` / `0x1001`，固件真名与 unit ID 合并）、USB 串口、HID 电池 IOCTL 与标准 HID 电池字段。
3. **XInput / WGI 手柄**：最多 4 个槽位，原生四档电量映射为 5 / 20 / 50 / 100%；连接方式按设备配置字段区分有线 / 2.4G / 蓝牙；已登记 Xbox 精英手柄 1 代 / 2 代具名型号（WGI 按 VID/PID 自动命名）。

### 内置协议覆盖

| 品牌 | 设备型号 | 通信方式 |
|---|---|---|
| 0x83 通用 | 0x83 特征报告通用帧（中颖 / 万灵 / 兰族 / 游狼 / 迈从贴牌） | HID Feature 写读 |
| 艾酷 Akko | 艾酷 Akko V9 Dash Pro 键盘<br>艾酷 Akko Dash V9 Ultra 键盘<br>艾酷 Akko Pulse01 8K 无线鼠标<br>艾酷 Akko R87 键盘<br>艾酷 Akko R100 键盘<br>御斧 ROYALAXE Y98 键盘<br>艾酷 Akko 无线键盘（320F:5152）<br>艾酷 Akko Gem 01 键盘<br>Akko 无线鼠标 8K（38EE:0024）<br>艾酷 Akko Verge S9 Ultra 耳机<br>艾酷 Akko / 魔极客 MonsGeek 2.4G 无线键盘（3151:5038 接收器） | HID 写读；HID Feature 写读 |
| 艾泰克 ATK | 艾泰克 ATK F1 Pro Max 鼠标<br>艾泰克 ATK F1 V3 鼠标<br>艾泰克 ATK F1 Ultimate 鼠标<br>艾泰克 ATK A9 Ultimate 鼠标<br>艾泰克 ATK Zero 鼠标<br>艾泰克 ATK 烈空 U2 SE 鼠标<br>艾泰克 ATK 烈空 U2 鼠标<br>艾泰克 ATK 烈空 U2 Plus 鼠标<br>艾泰克 ATK A9 NK 鼠标<br>艾泰克 ATK 烈空 U2 Ultra 鼠标<br>艾泰克 ATK A9 PRO MAX 8K 鼠标<br>艾泰克 ATK N9V2 ULTIMATE 耳机<br>艾泰克 ATK N9 V2 ULTRA 耳机<br>艾泰克 ATK V100 键盘<br>艾泰克 ATK Z87 系列键盘<br>艾泰克 ATK 烈空幻影 PHANTOM 8K / 8K M1 接收器<br>艾泰克 ATK A9 Air+ 鼠标<br>艾泰克 ATK X1 Ultimate 鼠标<br>艾泰克 ATK 蜻蜓 A9 NB Ultra 鼠标<br>艾泰克 ATK X1 NearLink 鼠标<br>艾泰克 ATK F1 NearLink 鼠标<br>艾泰克 ATK X1 NearLink 鼠标（有线）<br>艾泰克 ATK F1 NearLink 鼠标（有线）<br>艾泰克 ATK A9 Ultimate NearLink 鼠标（有线）<br>艾泰克 ATK A98 Pro 键盘<br>艾泰克 ATK YOGO 75 PRO 键盘<br>艾泰克 ATK / 威界 VXE NK 鼠标（373B:11DC）<br>艾泰克 ATK / 威界 VXE 无线鼠标（373B:12CD）<br>艾泰克 ATK A9 PRO MAX 2.0 NK 鼠标<br>艾泰克 ATK A9 PLUS 2.0 NK 鼠标<br>艾泰克 ATK A9 2.0 NK 鼠标<br>艾泰克 ATK A9 3.0 NK 鼠标<br>艾泰克 ATK PHANTOM ULTIMATE 鼠标<br>艾泰克 ATK ZERO+ 鼠标<br>艾泰克 ATK N9 V2 PRO 耳机<br>艾泰克 ATK A9 Ultra Max 2.0 鼠标<br>艾泰克 ATK X1 Pro Max 鼠标（有线）<br>艾泰克 ATK MAD R+ 鼠标（有线）<br>艾泰克 ATK A9 Plus NK 鼠标<br>艾泰克 ATK F1 V3 LEVIATAN+ 鼠标<br>艾泰克 ATK 8K 接收器-H 鼠标<br>艾泰克 ATK A87 Pro 键盘<br>艾泰克 ATK A9 Air 大师+ 鼠标<br>艾泰克 ATK V75X 有线键盘<br>艾泰克 ATK X1 鼠标<br>艾泰克 ATK A9 PRO 鼠标<br>艾泰克 ATK 1K 无线鼠标接收器（Holtek）<br>艾泰克 ATK 8K 无线鼠标接收器（Holtek）<br>艾泰克 ATK 8K Nano 无线接收器<br>艾泰克 ATK Mercury I / M1 耳机 | HID 写读；HID Feature 写读 |
| 奥帝兹 Audeze | 奥帝兹 Audeze Maxwell Xbox 耳机<br>奥帝兹 Audeze Maxwell 耳机<br>奥帝兹 Audeze Maxwell 2 耳机 | HID 写读 |
| 奥丁 Glorious | Glorious Model I 2 Wireless 鼠标<br>Glorious Model O 2 Wireless 鼠标（093A:822D）<br>Glorious Model D 2 Wireless 鼠标<br>Glorious Model O 2 Mini Wireless 鼠标<br>Glorious Model O Wireless 鼠标<br>Glorious Model D Wireless 鼠标<br>Glorious Model O- Wireless 鼠标<br>Glorious Model D- Wireless 鼠标<br>Glorious Model O PRO Wireless 鼠标<br>Glorious Series One PRO Wireless 鼠标<br>Glorious Model O 2 Wireless 鼠标（258A:2033）<br>Glorious Model D 2 PRO 鼠标<br>Glorious Model O 2 PRO 4K/8K 鼠标 | 被动监听；HID Feature 写读 |
| 八位堂 8BitDo | 八位堂 8BitDo Ultimate 2.4G 手柄<br>八位堂 8BitDo 手柄<br>八位堂 8BitDo Retro 87 键盘 | 被动监听；HID 写读 |
| 北通 BETOP | 北通 BETOP 宙斯 2 手柄<br>北通 BETOP T9 手柄<br>北通 BETOP 鲲鹏 40 KP40A 手柄<br>北通 BETOP 鲲鹏 20 KP20 手柄<br>北通 BETOP KP40D 手柄<br>北通 BETOP KP40A（鲲鹏 40）手柄<br>北通 BETOP KP40B（鲲鹏 40）手柄<br>北通 BETOP KP40MCK 鸣潮联名款手柄<br>北通 BETOP KP40MCF 鸣潮联名款手柄<br>北通 BETOP KP70A（鲲鹏 70 AI 旗舰）手柄<br>北通 BETOP KP70C（鲲鹏 70 6D 升级款）手柄<br>北通 BETOP KP20D（鲲鹏 20 绝尘白）手柄<br>北通 BETOP KP20DL（战双帕弥什联名款）手柄<br>北通 BETOP KP50B（鲲鹏 50 云翼白）手柄<br>北通 BETOP KP50C（鲲鹏 50 星穹紫）手柄<br>北通 BETOP KP50D（解限机联名款）手柄<br>北通 BETOP KP50E（解限机联名款）手柄<br>北通 BETOP KP70A1（鲲鹏 70 午马限定款）手柄<br>北通 BETOP KP70B（鲲鹏 70 AI 智控旗舰）手柄<br>北通 BETOP KP70C1（鲲鹏 70 异环联名款）手柄<br>北通 BETOP KP70C2（鲲鹏 70 异环联名款）手柄 | 被动监听；HID 写读 |
| 寸渊影弑 DARKRIM | 寸渊影弑 DARKRIM SHADOW 耳机 | HID 写读 |
| 达尔优 DAREU | 达尔优 DAREU A950 有线鼠标<br>达尔优 DAREU A955 有线鼠标<br>达尔优 DAREU EM901X 鼠标<br>达尔优 DAREU EK75 Pro 键盘<br>达尔优 DAREU A980 Pro 鼠标<br>达尔优 DAREU EH925 耳机<br>达尔优 DAREU CM610 MAX 鼠标<br>达尔优 DAREU A950 PRO 鼠标<br>达尔优 DAREU AE6 V2 鼠标<br>达尔优 DAREU EM901X 鼠标（1074 / 1090 接收器）<br>达尔优 DAREU 无线鼠标（1062 接收器）<br>达尔优 DAREU AE7 鼠标<br>达尔优 DAREU A950G 鼠标<br>达尔优 DAREU A950 Pro 鼠标（260D:1112）<br>达尔优 DAREU A950 Wing 鼠标（260D:1334）<br>达尔优 DAREU 无线鼠标（1108 接收器）<br>达尔优 DAREU 无线鼠标（1219 接收器）<br>达尔优 DAREU 无线鼠标（1227 接收器）<br>达尔优 DAREU 无线鼠标（1288 接收器）<br>达尔优 DAREU EM901 2.4G 接收器<br>达尔优 DAREU EH755 耳机<br>达尔优 DAREU A950 AIR V2 鼠标<br>达尔优 DAREU A950 Wing 鼠标<br>达尔优 DAREU A950 PRO Mg 鼠标<br>达尔优 DAREU EK75 键盘<br>达尔优 DAREU Z82 键盘<br>达尔优 DAREU A104 键盘<br>达尔优 DAREU A98 键盘<br>达尔优 DAREU A87 PRO 键盘<br>达尔优 DAREU EK87 PRO 键盘<br>达尔优 DAREU Z82 PRO 键盘<br>达尔优 DAREU A75 PRO 键盘<br>达尔优 DAREU A98 RT 键盘<br>达尔优 DAREU COOL 98 键盘<br>达尔优 DAREU FK98 键盘<br>达尔优 DAREU A104 PRO 8K V2 键盘<br>达尔优 DAREU FLEX 87 键盘<br>达尔优 DAREU CM610 PRO 鼠标<br>达尔优 DAREU A980 PRO MAX 鼠标<br>达尔优 DAREU A950 AIR 鼠标<br>达尔优 DAREU 2.4G 接收器（260D:0037）<br>达尔优 DAREU 2.4G 接收器（260D:0211） | HID 写读；被动监听 |
| 达摩鲨 Darmoshark | 达摩鲨 Darmoshark 4K 无线鼠标<br>达摩鲨 Darmoshark M3 ULTRA 鼠标<br>达摩鲨 Darmoshark 无线鼠标（1915:0801）<br>达摩鲨 Darmoshark M3 PRO MAX 鼠标<br>达摩鲨 Darmoshark M3 Micro Pro 鼠标<br>达摩鲨 Darmoshark M3 Micro V2 鼠标<br>达摩鲨 Darmoshark M3 PRO 鼠标（有线）<br>达摩鲨 Darmoshark M3 鼠标<br>达摩鲨 Darmoshark M3S 鼠标 | HID Feature 写读；HID 写读 |
| 多彩 / 英菲克 | Xenta / 多彩 / 英菲克 2.4G 通用鼠标<br>Xenta / 多彩 / 英菲克 2.4G 通用鼠标（FA55 接收器） | 被动监听 |
| 多彩 DELUX | 多彩 DELUX M800 mini 鼠标<br>多彩 DELUX M600 Pro 鼠标<br>多彩 DELUX M900 Pro 鼠标<br>多彩 DELUX M900 Mini 鼠标<br>多彩 DELUX 1K 无线鼠标（FB23 接收器）<br>多彩 DELUX 无线鼠标（225B 接收器）<br>多彩 DELUX M700 PRO+ 鼠标<br>多彩 DELUX 无线鼠标（2260 接收器）<br>多彩 DELUX GH8K 鼠标<br>多彩 DELUX M900 Ultra 鼠标<br>多彩 DELUX M800 Pro 鼠标 | 被动监听；HID 写读；HID Feature 写读 |
| 恩杰 NZXT | 恩杰 NZXT Lift Elite 无线鼠标 | HID 写读 |
| 飞利浦 Philips | 飞利浦 Philips Evnia SPK9418 鼠标<br>飞利浦 Philips Evnia 8K 鼠标<br>飞利浦 Philips Evnia 鼠标（25AA:2010） | HID 写读 |
| 飞智 Flydigi | 飞智 Flydigi 黑武士 2 手柄<br>飞智 Flydigi 黑武士 3 手柄<br>飞智 Flydigi 八爪鱼 3 手柄<br>飞智 Flydigi 八爪鱼 4 手柄<br>飞智 Flydigi 冰原狼 2 手柄<br>飞智 Flydigi Vader 4 Pro 手柄<br>飞智 Flydigi APEX5 手柄<br>飞智 Flydigi APEX 6 手柄<br>飞智 Flydigi 黑武士 5 Pro 手柄 | HID 写读 |
| 腹灵 FL-ESPORTS | 腹灵 FL-ESPORTS FL980 V3 键盘 | HID Feature 写读 |
| 盖世小鸡 GameSir | 盖世小鸡 GameSir G7 Pro 8K 手柄<br>盖世小鸡 GameSir G7 Pro 手柄（0B 查询）<br>盖世小鸡 GameSir Nova Vision 手柄<br>盖世小鸡 GameSir 旋风 2 Cyclone 2 手柄<br>盖世小鸡 GameSir G7 Pro 手柄<br>盖世小鸡 GameSir G7 Pro 手柄（6701 / 0F 0B 查询）<br>盖世小鸡 GameSir NovaPro 手柄<br>盖世小鸡 GameSir Super Nova 手柄<br>盖世小鸡 GameSir Tarantula Pro 手柄<br>盖世小鸡 GameSir T3XS 手柄<br>盖世小鸡 GameSir Nova 手柄（1040 接收器）<br>盖世小鸡 GameSir G7 Pro 手柄（3537:1022 接收器）<br>盖世小鸡 GameSir Nova 2 / 启明星 2 手柄<br>盖世小鸡 GameSir Nova 2 Lite 手柄 | HID 写读 |
| 高斯 GANSS | 高斯 GANSS GS3104T-Pro 键盘<br>高斯 GANSS GS3108T 键盘 | HID 写读 |
| 攻击鲨 Attack Shark | 攻击鲨 Attack Shark R11 Ultra 鼠标<br>攻击鲨 Attack Shark X8 Pro 鼠标<br>攻击鲨 Attack Shark V6 鼠标<br>攻击鲨 Attack Shark X6 鼠标<br>攻击鲨 Attack Shark V3 Pro 鼠标<br>攻击鲨 Attack Shark V3 鼠标<br>攻击鲨 Attack Shark X3 Pro 鼠标<br>攻击鲨 Attack Shark X3 鼠标<br>攻击鲨 Attack Shark X1 鼠标<br>攻击鲨 Attack Shark X11 Pro 鼠标<br>攻击鲨 Attack Shark X8 SE 鼠标<br>攻击鲨 Attack Shark X8 Plus 鼠标<br>攻击鲨 Attack Shark G3 Pro 鼠标<br>攻击鲨 Attack Shark X98 键盘 | HID 写读；被动监听 |
| 海盗船 Corsair | 海盗船 Corsair HS80 Max Wireless 耳机<br>海盗船 Corsair HS80 RGB USB 耳机<br>海盗船 Corsair HS80 RGB Wireless 耳机<br>海盗船 Corsair Virtuoso RGB Wireless 耳机<br>海盗船 Corsair Virtuoso Max 耳机<br>海盗船 Corsair Virtuoso RGB Wireless SE 耳机<br>海盗船 Corsair Virtuoso RGB Wireless XT 耳机<br>海盗船 Corsair Void v2 Wireless 耳机<br>海盗船 Corsair Bragi 通用无线设备<br>海盗船 Corsair Void Elite Wireless 耳机<br>海盗船 Corsair Void 无线耳机<br>海盗船 Corsair Void Pro 无线耳机<br>海盗船 Corsair HS70 无线耳机<br>海盗船 Corsair Sabre V2 Pro 鼠标<br>海盗船 Corsair Sabre V2 Pro MG 鼠标<br>海盗船 Corsair VANGUARD 96 Wireless 键盘<br>海盗船 Corsair VANGUARD 99 AIR Wireless 键盘<br>海盗船 Corsair NIGHTSWORD V2 Wireless 鼠标<br>海盗船 Corsair Sabre V2 Pro Ultralight 鼠标<br>海盗船 Corsair Sabre V2 Pro Wireless CF 鼠标<br>海盗船 Corsair HS35 v3 耳机<br>海盗船 Corsair Dark Core RGB Pro SE 鼠标<br>海盗船 Corsair M65 RGB Ultra Wireless 鼠标<br>海盗船 Corsair M75 Wireless 鼠标<br>海盗船 Corsair M75 Air 鼠标<br>海盗船 Corsair M55 Wireless 鼠标<br>海盗船 Corsair Scimitar Elite Wireless SE 鼠标<br>海盗船 Corsair Scimitar RGB Elite Wireless 鼠标<br>海盗船 Corsair K65 PLUS Wireless 键盘<br>海盗船 Corsair Dark Core RGB Pro 鼠标<br>海盗船 Corsair Harpoon RGB Wireless 鼠标<br>海盗船 Corsair Harpoon V2 Wireless 鼠标<br>海盗船 Corsair Ironclaw RGB Wireless 鼠标<br>海盗船 Corsair Ironclaw Wireless SE 鼠标<br>海盗船 Corsair K57 RGB Wireless 键盘<br>海盗船 Corsair Katar Pro Wireless 鼠标<br>海盗船 Corsair Katar Elite Wireless 鼠标<br>海盗船 Corsair Sabre RGB Pro Wireless 鼠标<br>海盗船 Corsair Nightsabre Wireless 鼠标<br>海盗船 Corsair Darkstar Wireless 鼠标<br>海盗船 Corsair K100 Air Wireless 键盘<br>海盗船 Corsair K70 Pro Mini Wireless 键盘<br>海盗船 Corsair K70 Core TKL Wireless 键盘<br>海盗船 Corsair MAKR 75 键盘<br>海盗船 Corsair SABRE v3 PRO 鼠标<br>海盗船 Corsair SABRE v3 PRO 鼠标（有线） | HID 写读 |
| 黑爵 AJAZZ | 黑爵 AJAZZ AJ199 4K 鼠标<br>黑爵 AJAZZ AK820 Max Plus 键盘<br>黑爵 AJAZZ AJ159P 鼠标<br>黑爵 AJAZZ MK87 带屏版 键盘<br>黑爵 AJAZZ MK87 Pro 键盘<br>黑爵 AJAZZ AJ179 V2 鼠标<br>黑爵 AJAZZ AK820 Pro 键盘（Jackrabbit QMK 固件）<br>黑爵 AJAZZ AJ199 PRO 鼠标<br>黑爵 AJAZZ AJ159 NearLink 接收器（7768:6426）<br>黑爵 AJAZZ AJ159 NL 鼠标<br>黑爵 AJAZZ AJ159 NL P 鼠标<br>黑爵 AJAZZ AJ179 NL 鼠标<br>黑爵 AJAZZ AJ179 NL P 鼠标<br>黑爵 AJAZZ AK820 Max 键盘接收器（0C45:FEFD）<br>黑爵 AJAZZ 无线鼠标（A8A4:2266）<br>黑爵 AJAZZ AJ139 V2 MC 鼠标（有线）<br>黑爵 AJAZZ AJ179 鼠标（有线）<br>黑爵 AJAZZ AK870 键盘<br>黑爵 AJAZZ T520 鼠标<br>黑爵 AJAZZ AJ200 / AJ200P 鼠标<br>黑爵 AJAZZ AJ200P NL AI MC 鼠标<br>黑爵 AJAZZ AJ139 V4 鼠标<br>黑爵 AJAZZ AJ139P 鼠标<br>黑爵 AJAZZ AJ159 V3 鼠标<br>黑爵 AJAZZ AJ135 V2 Ultra 鼠标<br>BOW MB163P 鼠标<br>黑爵 AJAZZ AK108 V2 键盘<br>黑爵 AJAZZ AK820 键盘<br>黑爵 AJAZZ AK820 MAX 键盘 | HID 写读；HID Feature 写读 |
| 红龙 Redragon | 红龙 Redragon M916 鼠标<br>红龙 Redragon K1NG M999 鼠标<br>红龙 Redragon M916 Pro 鼠标<br>红龙 Redragon M913 鼠标<br>红龙 Redragon Arlokks K742B 键盘<br>红龙 Redragon K719 PRO 键盘<br>红龙 Redragon K552 无线键盘<br>红龙 Redragon M991 鼠标<br>红龙 Redragon K1NG Max 鼠标<br>红龙 Redragon M913 Impact Elite 鼠标<br>红龙 Redragon M915RGB-WL 鼠标<br>红龙 Redragon Sniper Pro 鼠标<br>红龙 Redragon Vampire Elite 鼠标<br>红龙 Redragon M602-KS 鼠标<br>红龙 Redragon M690 Pro 鼠标<br>红龙 Redragon M910-KS 鼠标<br>红龙 Redragon M811 Pro 鼠标 | HID 写读；HID Feature 写读 |
| 华硕 ASUS | 华硕 ASUS ROG Strix Go 2.4 (USB) 风行 GO 耳机<br>华硕 ASUS TUF Gaming H3 Wireless 耳机<br>华硕 ASUS MD200 鼠标<br>华硕 ASUS ProArt Mouse MD301 鼠标<br>华硕 ASUS 天选 TX75 Analog Gaming Keyboard 键盘<br>华硕 TUF Gaming M4 Wireless 鼠标<br>华硕 天选 TX Gaming Mouse 鼠标<br>华硕 天选 TX Gaming Mouse Mini 鼠标<br>华硕 天选 TX Gaming Mouse Mini Miku Edition 鼠标<br>华硕 TUF Gaming Mini Miku Edition 鼠标 | HID Feature 读；HID 写读 |
| 华硕 ROG | 华硕 ROG Cetra 降临 Open Wireless 耳机<br>华硕 ROG Cetra 降临 SpeedNova 耳机<br>华硕 ROG Strix Impact II Wireless 影刃 2 无线鼠标<br>华硕 ROG Raikiri II 雷切 2 手柄<br>华硕 ROG Azoth 夜魔 键盘<br>华硕 ROG Azoth 96 HE 夜魔 96 HE 键盘<br>华硕 ROG Azoth Extreme 夜魔 Extreme 键盘<br>华硕 ROG Azoth Extreme SE 夜魔 Extreme SE 键盘<br>华硕 ROG Azoth X 夜魔 X 键盘<br>华硕 ROG Falchion 魔导士 键盘<br>华硕 ROG Falchion RX Low Profile 魔导士 RX LP 键盘<br>华硕 ROG Strix Scope II 96 Wireless 游侠 2 96 键盘<br>华硕 ROG Strix Scope II 96 RX Wireless 游侠 2 96 RX 键盘<br>华硕 ROG Strix Scope RX TKL Wireless 游侠 RX TKL 键盘<br>华硕 ROG Claymore II 键盘<br>华硕 ROG Strix Scope NX Wireless Deluxe 键盘<br>华硕 ROG Azoth Extreme Edition 20 夜魔 Extreme Edition 20 键盘<br>华硕 ROG Strix Morph 96 Wireless 术士 98 键盘<br>华硕 ROG Strix Morph 96 X Wireless 术士 98 X 键盘<br>华硕 ROG Strix Morph 96 Wireless PBZ 术士 98 影之刃零限定版 键盘<br>华硕 ROG Azoth II 夜魔 II 键盘<br>华硕 ROG Falcata 影魔 键盘<br>华硕 ROG Falchion Ace 65 HE Wireless 魔导士 Ace 65 HE 键盘<br>华硕 ROG Falchion Ace TKL HE Wireless 魔导士 Ace TKL HE 键盘<br>华硕 ROG Gladius III Aimpoint 战刃 3 AimPoint 无线鼠标<br>华硕 ROG Gladius III Aimpoint EVA-02 战刃 3 EVA-02 鼠标<br>华硕 ROG Harpe Ace Aim Lab Edition 龙鳞 ACE Aim Lab 鼠标<br>华硕 ROG Keris Wireless Aimpoint 刃 无线 AimPoint 鼠标<br>华硕 ROG Keris II Ace 刃 II Ace 鼠标<br>华硕 ROG Keris II Origin 刃 II Origin 鼠标<br>华硕 ROG Keris II Origin KJP 刃 II Origin 小岛工作室联名 鼠标<br>华硕 ROG Harpe Ace Mini 龙鳞 ACE Mini 鼠标<br>华硕 ROG Harpe Ace Extreme 龙鳞 ACE Extreme 鼠标<br>华硕 ROG Strix Impact III Wireless 影刃 3 无线鼠标<br>华硕 ROG Harpe II Ace 龙鳞 2 Ace 鼠标<br>华硕 ROG Harpe II Extreme 龙鳞 2 Extreme 鼠标<br>华硕 ROG Gladius III Wireless 战刃 3 无线鼠标<br>华硕 ROG Chakram X 魔刃 X 无线鼠标<br>华硕 ROG Spatha X 无线鼠标<br>华硕 ROG Chakram 魔刃 无线鼠标<br>华硕 ROG Keris Wireless 刃 无线鼠标<br>华硕 ROG Keris Wireless EVA Edition 鼠标<br>华硕 ROG Pugio II 无线鼠标<br>华硕 ROG Gladius II Wireless 战刃 2 无线鼠标<br>华硕 ROG Strix Carry 无线鼠标<br>华硕 ROG Pelta 破风 无线耳机<br>华硕 ROG Delta II 棱镜 2 无线耳机<br>华硕 ROG Delta II 棱镜 2 影之刃零限定版 耳机<br>华硕 ROG Strix Go 2.4 风行 GO 耳机<br>华硕 ROG Strix Go 2.4 风行 GO Electro Punk 耳机 | HID 写读 |
| 极度未知 HyperX | 极度未知 HyperX Cloud III Wireless 耳机<br>极度未知 HyperX Cloud II Core Wireless 耳机<br>极度未知 HyperX Instant Pair 接收器（Cloud III S / Cloud Flight 2）<br>极度未知 HyperX Cloud MIX 2 耳机<br>极度未知 HyperX Cloud III S 耳机<br>极度未知 HyperX Cloud Stinger 3 耳机<br>极度未知 HyperX Pulsefire Haste 2 Core Wireless 鼠标<br>极度未知 HyperX Pulsefire Haste 2 无线鼠标<br>极度未知 HyperX Pulsefire Saga Pro 鼠标<br>极度未知 HyperX Cloud II Wireless（Kingston 版）耳机<br>极度未知 HyperX Pulsefire Haste / Haste Wireless 鼠标<br>极度未知 HyperX Pulsefire Dart 鼠标<br>极度未知 HyperX Pulsefire Haste 2 S 鼠标<br>极度未知 HyperX Pulsefire Haste 2 Pro 鼠标<br>极度未知 HyperX Pulsefire Haste 2 Mini 鼠标<br>极度未知 HyperX Cloud Alpha 2 耳机<br>极度未知 HyperX Cloud Flight 2 耳机<br>极度未知 HyperX Cloud Flight 耳机（旧接收器）<br>极度未知 HyperX Cloud Flight 耳机（新接收器）<br>极度未知 HyperX Cloud Flight PlayStation 版耳机（0951:1749）<br>极度未知 HyperX Cloud Flight 耳机（HP 接收器）<br>极度未知 HyperX Cloud Alpha Wireless 耳机<br>极度未知 HyperX Cloud II Wireless 耳机<br>极度未知 HyperX Cloud Flight PlayStation 版耳机（03F0:0C8C）<br>极度未知 HyperX Cloud Stinger 2 Wireless 耳机<br>极度未知 HyperX Cloud Stinger Core Wireless 耳机 | HID 写读；被动监听；HID Feature 写读 |
| 捷波朗 Jabra | 捷波朗 Jabra Link 390 无线耳机<br>捷波朗 Jabra Link 380 / Evolve2 65 耳机<br>捷波朗 Jabra Evolve2 65 Flex 耳机<br>捷波朗 Jabra Evolve2 65 Flex 耳机（USB 直连）<br>捷波朗 Jabra Evolve3 75 耳机 | HID 写读 |
| 京东京造 | 京东京造 JZ M5 无线鼠标接收器（D107）<br>京东京造 JZ M5 无线鼠标接收器（D108）<br>京东京造无线鼠标（Keychron Link-KM 代工） | HID 写读 |
| 机械师 MACHENIKE | 机械师 MACHENIKE L8 Air 鼠标<br>机械师 MACHENIKE L8 Max 鼠标（2284 接收器）<br>机械师 MACHENIKE L8 Max 鼠标（225F 接收器）<br>机械师 MACHENIKE L8 Max 鼠标（369B:0044）<br>机械师 MACHENIKE L8 Max 8K 鼠标<br>机械师 MACHENIKE L7 Arctic / L7 Mix 鼠标<br>机械师 MACHENIKE ML9 MINI 8K 鼠标（有线）<br>机械师 MACHENIKE L7 Mix 8K 鼠标<br>机械师 MACHENIKE M7 Pro 鼠标<br>机械师 MACHENIKE M721 鼠标 | HID 写读；HID Feature 写读 |
| 珂芝 KZZI | 珂芝 KZZI EVision 键盘（22FB 等） | HID 写读 |
| 渴创 Keychron | 渴创 Keychron Nape Pro 轨迹球<br>渴创 Keychron K5 Max 键盘<br>渴创 Keychron K10 HE ANSI 键盘<br>渴创 Keychron Q6 Ultra 8K 键盘<br>渴创 Keychron M1 鼠标<br>渴创 Keychron M2 鼠标<br>渴创 Keychron M2 Mini 鼠标<br>渴创 Keychron M3 鼠标<br>渴创 Keychron M3 Mini 鼠标<br>渴创 Keychron M6 鼠标<br>渴创 Keychron M7 鼠标<br>渴创 Keychron M4 鼠标<br>渴创 Keychron M5 鼠标<br>渴创 Keychron Ultra-Link 8K 鼠标接收器<br>渴创 Keychron M3 4K 鼠标<br>渴创 Keychron Nape Pro 鼠标<br>渴创 Keychron Link-KM 鼠标<br>渴创 Keychron TurboLink 8K 鼠标接收器<br>渴创 Keychron G6 HE 8K 鼠标<br>渴创 Keychron BM25 鼠标<br>CANDYSIGN Link 鼠标接收器<br>渴创 Keychron 无线接收器（B1 Pro）<br>渴创 Keychron M6 8K 鼠标<br>渴创 Keychron Ultra-Link 8K 鼠标接收器（Nordic）<br>渴创 Keychron K8 Max 键盘<br>渴创 Keychron 1K Link 接收器（QMK 键盘） | HID 写读；HID Feature 写读 |
| 骷髅头 Skullcandy | 骷髅头 Skullcandy PLYR 耳机<br>骷髅头 Skullcandy Crusher PLYR 720 耳机 | HID 写读 |
| 酷冷至尊 Cooler Master | 酷冷至尊 Cooler Master MM712 鼠标<br>酷冷至尊 Cooler Master MM731 鼠标 | HID 写读 |
| 莱奥伯格 LEOBOG | 莱奥伯格 LEOBOG Hi75c Pro 键盘<br>莱奥伯格 LEOBOG HI98PRO 键盘<br>莱奥伯格 LEOBOG Hi87 Pro 键盘<br>莱奥伯格 LEOBOG X98 Pro 键盘 | HID 写读 |
| 兰族 LAMZU | 兰族 LAMZU Atlantis 4K 鼠标<br>兰族 LAMZU Paro Aurora 鼠标<br>兰族 LAMZU Maya X 鼠标（37B0 / 373E）<br>兰族 LAMZU Maya X V2 鼠标<br>兰族 LAMZU Orbital 8K 鼠标<br>兰族 LAMZU Tachi 鼠标<br>兰族 LAMZU Tachi Lite 鼠标<br>兰族 LAMZU Maya 鼠标<br>兰族 LAMZU Maya M 鼠标<br>兰族 LAMZU Thorn 鼠标<br>兰族 LAMZU Thorn V2 鼠标<br>兰族 LAMZU Atlantis OG Champion 鼠标<br>兰族 LAMZU Atlantis Mini 鼠标<br>兰族 LAMZU Orcus 鼠标<br>兰族 LAMZU Orcus V2 鼠标<br>兰族 LAMZU Mini 鼠标<br>兰族 LAMZU LX11 鼠标<br>兰族 LAMZU Inca V2 鼠标<br>兰族 LAMZU Inca 鼠标 | HID 写读；HID Feature 写读 |
| 狼途 Langtu | 狼途 Langtu SXS-W910 鼠标<br>狼途 Langtu M8LED PRO 鼠标<br>狼途 LANGTU T87 Ultra 键盘<br>狼途 LANGTU T75 键盘 | HID Feature 写读；HID 写读 |
| 狼蛛 AULA | 狼蛛 AULA HERO 68 Air 键盘<br>狼蛛 AULA 昆仑 L5 Ultra 鼠标<br>狼蛛 AULA 昆仑 X5 鼠标<br>狼蛛 AULA F87 Pro V2 C 键盘<br>狼蛛 AULA MINI60HE MAX 键盘<br>狼蛛 AULA NOVA98 键盘<br>狼蛛 AULA G7 Pro 耳机<br>狼蛛 AULA SC580 鼠标<br>狼蛛 AULA SC580X 鼠标<br>狼蛛 AULA A7 Pro 耳机（2.4G 接收器）<br>狼蛛 AULA SC580 SE 鼠标（5B5F 接收器 / 5B5E 有线）<br>狼蛛 AULA A8 耳机<br>狼蛛 AULA A7 耳机<br>狼蛛 AULA X9 Ultra 鼠标<br>狼蛛 AULA HERO 68 XS 键盘（有线）<br>狼蛛 AULA F99 Pro 键盘<br>狼蛛 AULA L9 Ultra 鼠标<br>狼蛛 AULA G9 耳机<br>狼蛛 AULA F108 Pro 键盘<br>狼蛛 AULA F75 键盘<br>狼蛛 AULA F87 Pro 键盘<br>狼蛛 AULA V3 SE 鼠标<br>狼蛛 AULA F87S 键盘<br>狼蛛 AULA L9 鼠标<br>狼蛛 AULA L9 Ultra+ 鼠标<br>狼蛛 AULA SC800 Max 鼠标<br>狼蛛 AULA SC880 Max 鼠标<br>狼蛛 AULA SC880 Ultra 鼠标<br>狼蛛 AULA X5 MAX 鼠标<br>狼蛛 AULA X5 Ultra 鼠标<br>狼蛛 AULA X5 mini 鼠标<br>狼蛛 AULA X6 MAX 鼠标<br>狼蛛 AULA X7 MAX 鼠标<br>狼蛛 AULA X9 Ultra 鼠标（38A6）<br>狼蛛 AULA V3 MAX 鼠标<br>狼蛛 AULA V5 Ultra 鼠标<br>狼蛛 AULA V5 MAX 鼠标<br>狼蛛 AULA V9 Ultra 鼠标<br>狼蛛 AULA V9 Ultra+ 鼠标<br>狼蛛 AULA SC900 V2 鼠标<br>狼蛛 AULA SC900 V2 Pro 鼠标<br>狼蛛 AULA SC900 V2 Ultra 鼠标<br>狼蛛 AULA SC900 V2 Master 鼠标<br>狼蛛 AULA GT330B MAX 鼠标<br>狼蛛 AULA GT330B Ultra 鼠标<br>狼蛛 AULA GT340B MAX 鼠标<br>狼蛛 AULA GT340B Ultra 鼠标<br>狼蛛 AULA M9 Pro Ultra 鼠标<br>狼蛛 AULA M9 Pro Max 鼠标<br>狼蛛 AULA GT310 Ultra 鼠标<br>狼蛛 AULA GT310 MAX 鼠标<br>狼蛛 AULA G508 鼠标<br>狼蛛 AULA G298 鼠标<br>狼蛛 AULA SI-A01 鼠标<br>狼蛛 AULA SI-A05 鼠标<br>狼蛛 AULA SI-A15 鼠标<br>狼蛛 AULA SI-A15 Ultra 鼠标 | HID 写读；HID Feature 读；HID Feature 写读；被动监听 |
| 雷柏 Rapoo | 雷柏 Rapoo Gaming Device 接收器<br>雷柏 Rapoo VT9 Pro 鼠标<br>雷柏 Rapoo VT9 Air 鼠标<br>雷柏 Rapoo MT760 鼠标<br>雷柏 Rapoo VT1 Pro Max 鼠标<br>雷柏 Rapoo VT3 Pro Max 鼠标<br>雷柏 Rapoo VT0 鼠标<br>雷柏 Rapoo VT0 Air MAX 鼠标<br>雷柏 Rapoo VT0 MAX 鼠标<br>雷柏 Rapoo VT0 MAX MASTER 鼠标<br>雷柏 Rapoo VT1 鼠标<br>雷柏 Rapoo VT1 MAX 鼠标<br>雷柏 Rapoo VT1S MAX V2 鼠标<br>雷柏 Rapoo VT1S V2 鼠标<br>雷柏 Rapoo VT2 鼠标<br>雷柏 Rapoo VT2 Air MAX V2 鼠标<br>雷柏 Rapoo VT2 MAX 鼠标<br>雷柏 Rapoo VT2 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT2 MAX V2 鼠标<br>雷柏 Rapoo VT2 V2 鼠标<br>雷柏 Rapoo VT2K MAX 鼠标<br>雷柏 Rapoo VT2S Air MAX V2 鼠标<br>雷柏 Rapoo VT2S MAX MASTER V2 鼠标<br>雷柏 Rapoo VT2S MAX V2 鼠标<br>雷柏 Rapoo VT2S V2 鼠标<br>雷柏 Rapoo VT3 鼠标<br>雷柏 Rapoo VT3 Air MAX V2 鼠标<br>雷柏 Rapoo VT3 MAX 鼠标<br>雷柏 Rapoo VT3 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT3 MAX V2 鼠标<br>雷柏 Rapoo VT3 PRO V2 鼠标<br>雷柏 Rapoo VT3 V2 鼠标<br>雷柏 Rapoo VT3S 鼠标<br>雷柏 Rapoo VT3S Air MAX V2 鼠标<br>雷柏 Rapoo VT3S Air Max 鼠标<br>雷柏 Rapoo VT3S MAX 鼠标<br>雷柏 Rapoo VT3S MAX MASTER 鼠标<br>雷柏 Rapoo VT3S MAX MASTER V2 鼠标<br>雷柏 Rapoo VT3S MAX V2 鼠标<br>雷柏 Rapoo VT3S PRO V2 鼠标<br>雷柏 Rapoo VT3S V2 鼠标<br>雷柏 Rapoo VT4 Air MAX V2 鼠标<br>雷柏 Rapoo VT4 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT4 MAX V2 鼠标<br>雷柏 Rapoo VT4 V2 鼠标<br>雷柏 Rapoo VT6 鼠标<br>雷柏 Rapoo VT6 MAX 鼠标<br>雷柏 Rapoo VT7 鼠标<br>雷柏 Rapoo VT7 Air MAX V2 鼠标<br>雷柏 Rapoo VT7 MAX 鼠标<br>雷柏 Rapoo VT7 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT7 MAX V2 鼠标<br>雷柏 Rapoo VT7 PRO V2 鼠标<br>雷柏 Rapoo VT7 V2 鼠标<br>雷柏 Rapoo VT7S Air MAX V2 鼠标<br>雷柏 Rapoo VT7S MAX MASTER V2 鼠标<br>雷柏 Rapoo VT7S MAX V2 鼠标<br>雷柏 Rapoo VT7S PRO V2 鼠标<br>雷柏 Rapoo VT7S V2 鼠标<br>雷柏 Rapoo VT8 Air MAX V2 鼠标<br>雷柏 Rapoo VT8 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT8 MAX V2 鼠标<br>雷柏 Rapoo VT8 V2 鼠标<br>雷柏 Rapoo VT9 鼠标<br>雷柏 Rapoo VT9 Air MAX V2 鼠标<br>雷柏 Rapoo VT9 MAX 鼠标<br>雷柏 Rapoo VT9 MAX MASTER V2 鼠标<br>雷柏 Rapoo VT9 MAX V2 鼠标<br>雷柏 Rapoo VT9 PRO V2 鼠标<br>雷柏 Rapoo VT9 V2 鼠标<br>雷柏 Rapoo VT9S Air MAX V2 鼠标<br>雷柏 Rapoo VT9S MAX MASTER V2 鼠标<br>雷柏 Rapoo VT9S MAX V2 鼠标<br>雷柏 Rapoo VT9S PRO V2 鼠标<br>雷柏 Rapoo VT9S V2 鼠标<br>雷柏 Rapoo V700DIY 键盘<br>雷柏 Rapoo V500PRO 键盘<br>雷柏 Rapoo VT9 PRO 鼠标<br>雷柏 Rapoo 无线鼠标（1211 接收器）<br>雷柏 Rapoo 无线鼠标（1227 接收器）<br>雷柏 Rapoo 无线鼠标（1230 接收器）<br>雷柏 Rapoo 无线鼠标（1231 接收器）<br>雷柏 Rapoo 无线鼠标（1235 接收器）<br>雷柏 Rapoo V30 PRO 4K 鼠标<br>雷柏 Rapoo VT960PRO 鼠标<br>雷柏 Rapoo 无线鼠标（184B 接收器）<br>雷柏 Rapoo VT9PRO Mini 鼠标<br>雷柏 Rapoo 无线鼠标（24AE:186A）<br>雷柏 Rapoo 无线鼠标（1844 接收器）<br>雷柏 Rapoo 无线鼠标（1846 接收器）<br>雷柏 Rapoo 无线鼠标（1847 接收器）<br>雷柏 Rapoo 无线鼠标（1849 接收器）<br>雷柏 Rapoo 无线鼠标（1851 接收器）<br>雷柏 Rapoo 无线鼠标（1871 接收器）<br>雷柏 Rapoo VT3 Pro（旧协议）鼠标<br>雷柏 Rapoo MT560 鼠标 | 被动监听；HID 写读 |
| 雷蛇 Razer | 雷蛇 Razer Viper V2 Pro 鼠标<br>雷蛇 Razer BlackShark V2 Pro (2020) 耳机<br>雷蛇 Razer Barracuda Pro 耳机<br>雷蛇 Razer Barracuda X (2022) 耳机（0552）<br>雷蛇 Razer BlackShark V2 Pro 2023 耳机<br>雷蛇 Razer Diamondback Chroma 鼠标<br>雷蛇 Razer Atheris 鼠标<br>雷蛇 Razer Pro Click 鼠标<br>雷蛇 Razer DeathAdder V2 X HyperSpeed 鼠标<br>雷蛇 Razer Cobra Pro 鼠标<br>雷蛇 Razer DeathAdder V3 HyperSpeed 鼠标<br>雷蛇 Razer Barracuda X Chroma 耳机<br>雷蛇 Razer Viper V3 HyperSpeed 鼠标<br>雷蛇 Razer DeathAdder V4 Pro 鼠标<br>雷蛇 Razer Basilisk V3 35K 鼠标<br>雷蛇 Razer Basilisk V3 Pro 35K 鼠标<br>雷蛇 Razer Basilisk X HyperSpeed 鼠标<br>雷蛇 Razer Naga Pro 鼠标<br>雷蛇 Razer Orochi V2 鼠标<br>雷蛇 Razer Naga V2 Pro 鼠标<br>雷蛇 Razer Naga V2 HyperSpeed 鼠标<br>雷蛇 Razer Basilisk V3 X HyperSpeed 鼠标<br>雷蛇 Razer Nari Essential 耳机<br>雷蛇 Razer Barracuda X (2021) 耳机<br>雷蛇 Razer Barracuda 2.4 耳机<br>雷蛇 Razer Kraken V4 耳机<br>雷蛇 Razer Lancehead Wireless 鼠标<br>雷蛇 Razer Mamba Wireless 鼠标<br>雷蛇 Razer Barracuda X (2022) 耳机（054E / 0550）<br>雷蛇 Razer Basilisk V3 Pro 鼠标<br>雷蛇 Razer DeathAdder V3 Pro 鼠标<br>雷蛇 Razer Viper V3 Pro 鼠标<br>雷蛇 Razer Viper V3 Pro SE 鼠标<br>雷蛇 Razer BlackShark V2 HyperSpeed 耳机<br>雷蛇 Razer Nari Ultimate 耳机<br>雷蛇 Razer Nari 耳机<br>雷蛇 Razer BlackShark V3 Pro for Xbox 耳机<br>雷蛇 Razer BlackShark V3 Pro for PlayStation 耳机<br>雷蛇 Razer BlackShark V3 for Xbox 耳机<br>雷蛇 Razer BlackShark V3 for PlayStation 耳机<br>雷蛇 Razer BlackShark V3 X 耳机<br>雷蛇 Razer Kraken V4 Pro 耳机<br>雷蛇 Razer Kraken Kitty V3 Pro 耳机<br>雷蛇 Razer Viper V4 Pro 鼠标<br>雷蛇 Razer BlackShark V3 Pro 耳机<br>雷蛇 Razer BlackShark V3 耳机<br>雷蛇 Razer Kraken V4 Pro 耳机（有线）<br>雷蛇 Razer BlackShark V2 Pro (Xbox) 耳机 | HID Feature 写读；HID Feature 读；HID 写读 |
| 雷神 THUNDEROBOT | 雷神 THUNDEROBOT ML903 mini 鼠标<br>雷神 THUNDEROBOT ML903 S 鼠标<br>雷神 THUNDEROBOT ML903 星闪 NearLink 鼠标<br>雷神 THUNDEROBOT 无线鼠标（369B:0144）<br>雷神 THUNDEROBOT ML903 鼠标（369B:0023）<br>雷神 THUNDEROBOT BlackShark 鼠标<br>雷神 THUNDEROBOT G03 Pro 8K 鼠标<br>雷神 THUNDEROBOT G03 Ultra 8K 鼠标<br>雷神 THUNDEROBOT G04 Air 鼠标<br>雷神 THUNDEROBOT G04 Pro 8K 鼠标<br>雷神 THUNDEROBOT G04 Ultra 8K 鼠标<br>雷神 THUNDEROBOT ML903 鼠标（2022:2865） | HID 写读；HID Feature 写读 |
| 联想 拯救者 | 联想拯救者 Legion M6X S 鼠标<br>联想拯救者 Legion M6X SE 鼠标<br>联想拯救者 Legion M6X L 鼠标<br>联想拯救者 Legion M6X Pro 鼠标<br>联想拯救者 Legion M6X Pro 8K 鼠标<br>联想拯救者 Legion K7 键盘<br>联想拯救者 Legion M6X 鼠标（17EF:61AF）<br>联想拯救者 Legion M410 鼠标（6197）<br>联想拯救者 Legion M410 鼠标（6198）<br>联想拯救者 Legion M220 鼠标<br>联想拯救者 Legion R360 鼠标<br>联想拯救者 Legion M500 鼠标 | HID 写读；HID Feature 写读 |
| 凌豹 LEOBOG | 凌豹 LEOBOG K98 Pro 键盘<br>凌豹 LEOBOG LB-M1Pro 鼠标<br>凌豹 LEOBOG M1 Pro 鼠标<br>凌豹 LEOBOG K98 键盘<br>凌豹 LEOBOG M5PRO Max 鼠标 | HID 写读；HID Feature 读；HID Feature 写读 |
| 罗技 Logitech | 罗技 Logitech G522 LIGHTSPEED 耳机<br>罗技 Logitech G325 耳机<br>罗技 Logitech G735 耳机<br>罗技 Logitech G435 耳机（046D:0ADF）<br>罗技 Logitech G PRO X 2 LIGHTSPEED 耳机<br>罗技 Logitech G PRO X 3 LIGHTSPEED 耳机<br>罗技 Logitech ASTRO A20 X 耳机 | HID 写读 |
| 迈从 MCHOSE | 迈从 MCHOSE G75 Pro 键盘<br>迈从 MCHOSE Z75S 键盘<br>迈从 MCHOSE K99 键盘<br>迈从 MCHOSE GX87 键盘<br>迈从 MCHOSE G75 键盘<br>迈从 MCHOSE A7 V3 Pro 鼠标<br>迈从 MCHOSE A7 V3 Ultra+ 鼠标<br>迈从 MCHOSE G87 V2 键盘<br>迈从 MCHOSE 41E4 键盘接收器<br>迈从 MCHOSE V9 Turbo+ 耳机<br>迈从 MCHOSE V9 Turbo 耳机（3837:600D）<br>迈从 MCHOSE X9 耳机<br>迈从 MCHOSE V9 Pro 2 耳机<br>迈从 MCHOSE R9 耳机<br>迈从 MCHOSE A5 V2 Ultra 鼠标<br>迈从 MCHOSE K7 Ultra 鼠标<br>迈从 MCHOSE V7 Pro 鼠标<br>迈从 MCHOSE G98 V3 键盘<br>迈从 MCHOSE K87 V3 键盘<br>迈从 MCHOSE A5 Ultra 鼠标<br>迈从 MCHOSE G87 V2 1K 键盘<br>迈从 MCHOSE G98 V2 键盘<br>迈从 MCHOSE G98 Pro 键盘<br>迈从 MCHOSE V9 PRO 耳机（291D:385D）<br>迈从 MCHOSE S9 PRO 耳机<br>迈从 MCHOSE G9 耳机<br>迈从 MCHOSE V9 耳机<br>迈从 MCHOSE G3 V2 鼠标<br>迈从 MCHOSE G3 A 鼠标<br>迈从 MCHOSE G3 V2 Pro 鼠标<br>迈从 MCHOSE A7e 鼠标<br>迈从 MCHOSE A7e Pro 鼠标<br>迈从 MCHOSE G7 鼠标<br>迈从 MCHOSE V9 Turbo 耳机（3837:6009）<br>迈从 MCHOSE K99 V3 键盘<br>迈从 MCHOSE K87S 2.4G 键盘<br>迈从 MCHOSE V9 PRO 耳机（C-Media 通道）<br>迈从 MCHOSE G9 PRO 耳机（C-Media 通道）<br>迈从 MCHOSE AX5 V2 鼠标（有线）<br>迈从 MCHOSE A7X Ultra 鼠标（有线）<br>迈从 MCHOSE A7 V2 Ultra+ 鼠标（有线）<br>迈从 MCHOSE A5 V2 Ultra 鼠标（有线）<br>迈从 MCHOSE K7 V2 Ultra+ 鼠标（有线）<br>迈从 MCHOSE A7 V3 Pro 鼠标（有线）<br>迈从 MCHOSE L7 Pro 鼠标<br>迈从 MCHOSE 旧 A7 鼠标<br>迈从 MCHOSE G7 Max 鼠标<br>迈从 MCHOSE A5 Pro 鼠标<br>迈从 MCHOSE A5 Pro Max 鼠标<br>迈从 MCHOSE AX5 Pro 鼠标<br>迈从 MCHOSE AX5 Pro Max 鼠标<br>迈从 MCHOSE A7 V2 Ultra 鼠标<br>迈从 MCHOSE A7 V2 Pro 鼠标<br>迈从 MCHOSE AX5 鼠标<br>迈从 MCHOSE L7 鼠标<br>迈从 MCHOSE M7 鼠标<br>迈从 MCHOSE A7 V2 Ultra+ 鼠标（输入报告变体）<br>迈从 MCHOSE A5 V3 鼠标<br>迈从 MCHOSE K7 V2 鼠标<br>迈从 MCHOSE A5 鼠标<br>迈从 MCHOSE A7X Ultra 鼠标<br>迈从 MCHOSE HUB native 无线（13 4A 帧）<br>迈从 MCHOSE HUB native 有线（Feature 06 87）<br>迈从 MCHOSE Feature 反码通用变体 | HID 写读；HID Feature 写读；被动监听 |
| 漫步者 HECATE | 漫步者 HECATE G3 MAX 无线耳机<br>漫步者 HECATE G4 MAX 底座版耳机<br>漫步者 HECATE GX03 ULTRA 真无线耳机<br>漫步者 HECATE G5 Max 耳机<br>漫步者 HECATE G5 Max 底座版耳机<br>漫步者 HECATE G5 Max V2 耳机<br>漫步者 HECATE G3M PRO 鼠标（706B）<br>漫步者 HECATE G3M PRO 鼠标（706E）<br>漫步者 HECATE G3M PRO 升级版 鼠标<br>漫步者 HECATE G3M ULTRA 鼠标<br>漫步者 HECATE G5M PRO Dual 8K 鼠标<br>漫步者 HECATE G2M PRO 鼠标<br>漫步者 HECATE G5M Pro 鼠标（35BB:D013）<br>漫步者 HECATE G5M Ultra 鼠标<br>漫步者 HECATE G3M PRO 鼠标（7065）<br>漫步者 HECATE G4M PRO 鼠标<br>漫步者 HECATE G4K 鼠标<br>漫步者 HECATE RX01 鼠标<br>漫步者 HECATE G5 Wireless 耳机<br>漫步者 HECATE G2 Max Wireless 耳机<br>漫步者 HECATE AIR 3 耳机<br>漫步者 HECATE G3 Wireless 耳机<br>漫步者 HECATE GX05 Master 耳机<br>漫步者 HECATE SX50 耳机<br>漫步者 HECATE G5M Pro 鼠标 | HID 写读 |
| 魅谷 IMECOO | 魅谷 IMECOO P1 鼠标 | HID 写读 |
| 墨将 MOJHON | 墨将 MOJHON 烈风2 GALE2 手柄 | HID 写读 |
| 魔咖 MONKA | 魔咖 MONKA K75 键盘<br>魔咖 MONKA 无线鼠标（F5E4 接收器） | HID 写读 |
| 怒喵 Angry Miao | 怒喵 Angry Miao AM Infinity 8K 鼠标<br>怒喵 Angry Miao AM Infinity .97 鼠标 | HID 写读 |
| 派世 Pulsar | 派世 Pulsar X2 鼠标<br>派世 Pulsar Link 8K 鼠标<br>派世 Pulsar Xlite V3 鼠标<br>派世 Pulsar X2 V3 鼠标<br>派世 Pulsar X2 V3 eS 鼠标<br>派世 Pulsar 8K 接收器（X2 V3 等）<br>派世 Pulsar Feinmann FO1 鼠标<br>派世 Pulsar 1K 接收器<br>派世 Pulsar PRO 接收器<br>派世 Pulsar ZYWOO The Chosen X 鼠标<br>派世 Pulsar XS-1 TenZ 鼠标（有线）<br>派世 Pulsar LINK 2 鼠标<br>派世 Pulsar eS Xlite 鼠标<br>派世 Pulsar eS X2 鼠标<br>派世 Pulsar XS-1 鼠标（有线）<br>派世 Pulsar X2A v3 鼠标（有线）<br>派世 Pulsar 鼠标接收器（484D:1002） | HID 写读 |
| 其他 | L9 X1 鼠标<br>Phantom PRO 无线鼠标<br>无线鼠标（A8A9:2222）<br>X7s Pro Max 鼠标<br>NearLink 无线鼠标（7768:6438）<br>HM420 鼠标<br>无线游戏鼠标（Evision 方案）<br>Carbon Wireless 鼠标 | HID Feature 写读；HID 写读 |
| 前行者 EWEADN | 前行者 EWEADN X87 键盘<br>前行者 EWEADN X87 Pro 键盘<br>前行者 EWEADN X98 Pro 键盘<br>前行者 EWEADN S9 PRO 8K 鼠标<br>前行者 EWEADN S7 无线鼠标<br>前行者 EWEADN S9 无线鼠标<br>前行者 EWEADN X23 Pro 鼠标<br>前行者 EWEADN A5 Pro 鼠标<br>前行者 EWEADN X98 (1K) Touch 键盘<br>前行者 EWEADN G2 SE 鼠标<br>前行者 EWEADN 8K 鼠标<br>前行者 EWEADN S9 鼠标 | HID 写读；HID Feature 写读 |
| 任天堂 Nintendo | 任天堂 Nintendo Joy-Con (L) 手柄<br>任天堂 Nintendo Joy-Con (R) 手柄<br>任天堂 Nintendo Switch Pro 手柄 | 被动监听 |
| 容源 Rongyuan | 容源 Rongyuan 2.4G 键盘接收器<br>容源 Rongyuan 2.4G 键盘接收器（扩展 PID） | HID Feature 写读 |
| 赛洛斯 Scyrox | 赛洛斯 Scyrox V8 鼠标（F5F4 接收器）<br>赛洛斯 Scyrox V8 8K 鼠标<br>赛洛斯 Scyrox V12L 鼠标<br>赛洛斯 Scyrox V8s 鼠标<br>赛洛斯 Scyrox V12M 鼠标<br>赛洛斯 Scyrox V12M Ultra 鼠标<br>赛洛斯 Scyrox V8S Turbo 8K 鼠标<br>赛洛斯 Scyrox V8S 鼠标（有线） | HID 写读 |
| 赛睿 SteelSeries | 赛睿 SteelSeries Arctis Nova Pro Wireless 无线基座<br>赛睿 SteelSeries Arctis Nova Pro Wireless 耳机<br>赛睿 SteelSeries Arctis Nova 7 WoW Edition 耳机<br>赛睿 SteelSeries Arctis Nova 7 耳机<br>赛睿 SteelSeries Arctis 7+ 耳机<br>赛睿 SteelSeries Arctis 7+ PS5 耳机<br>赛睿 SteelSeries Arctis 7+ Xbox 耳机<br>赛睿 SteelSeries Arctis 7+ Destiny 耳机<br>赛睿 SteelSeries Arctis Nova 5 耳机<br>赛睿 SteelSeries Arctis Nova 5X 耳机<br>赛睿 SteelSeries Arctis Nova 3P Wireless 耳机<br>赛睿 SteelSeries Arctis Nova 3X Wireless 耳机<br>赛睿 SteelSeries Arctis 1 Wireless 耳机<br>赛睿 SteelSeries Arctis 1 Wireless Xbox 耳机<br>赛睿 SteelSeries Arctis 7X 耳机<br>赛睿 SteelSeries Arctis 7P 耳机<br>赛睿 SteelSeries Arctis Pro Wireless 2019 耳机<br>赛睿 SteelSeries Arctis 7 耳机<br>赛睿 SteelSeries Arctis Pro GameDAC 耳机<br>赛睿 SteelSeries Arctis GameBuds 耳机<br>赛睿 SteelSeries Arctis GameBuds X 耳机<br>赛睿 SteelSeries Arctis 9 耳机<br>赛睿 SteelSeries Arctis Pro Wireless 耳机<br>赛睿 SteelSeries Arctis Nova Elite 耳机<br>赛睿 SteelSeries Arctis Nova Pro Omni 耳机<br>赛睿 SteelSeries Aerox 3 Wireless 鼠标<br>赛睿 SteelSeries Aerox 3 Wireless CS2 Dragon Lore 鼠标<br>赛睿 SteelSeries Aerox 5 Wireless 鼠标<br>赛睿 SteelSeries Aerox 5 Wireless Destiny 2 Edition 鼠标<br>赛睿 SteelSeries Aerox 5 Wireless Diablo IV Edition 鼠标<br>赛睿 SteelSeries Aerox 9 Wireless 鼠标<br>赛睿 SteelSeries Aerox 9 Wireless WOW Edition 鼠标<br>赛睿 SteelSeries Prime Wireless 鼠标<br>赛睿 SteelSeries Prime Mini Wireless 鼠标<br>赛睿 SteelSeries Rival 3 Wireless 鼠标<br>赛睿 SteelSeries Rival 650 Wireless 鼠标<br>赛睿 SteelSeries Arctis 7 (2018) 耳机 | HID 写读 |
| 水月雨 MOONDROP | 水月雨 MOONDROP GM01 Pro 耳机 | HID 写读 |
| 索尼 Sony | 索尼 Sony INZONE Mouse-A 鼠标<br>索尼 Sony DualShock 4 手柄（USB）<br>索尼 Sony INZONE H5 耳机（054C:0EBF）<br>索尼 Sony INZONE H9 II 耳机<br>索尼 Sony PULSE Explore 耳机<br>索尼 Sony PULSE Explore 耳机（USB 充电盒）<br>索尼 Sony INZONE Buds 耳机<br>索尼 Sony PULSE 3D 无线耳机<br>索尼 Sony Gold Wireless 耳机<br>索尼 Sony Platinum Wireless 耳机<br>索尼 Sony INZONE H9 耳机<br>索尼 Sony INZONE H7 耳机<br>索尼 Sony INZONE H5 耳机（054C:0EC0）<br>索尼 Sony DualSense 手柄（USB）<br>索尼 Sony DualSense Edge 手柄（USB） | HID 写读；被动监听；HID Feature 读 |
| 钛度 TAIDU | 钛度 TAIDU TSG809 鼠标<br>钛度 TAIDU HJSDZHI S1-V2 鼠标<br>钛度 Taidu TSG808 鼠标 | HID 写读 |
| 瓦尔基里 Valkyrie | 瓦尔基里 Valkyrie VK M3 Lite 鼠标（有线）<br>瓦尔基里 Valkyrie M1 Pro 鼠标（有线）<br>瓦尔基里 Valkyrie M2 鼠标（有线）<br>瓦尔基里 Valkyrie M2 Pro 鼠标（有线）<br>瓦尔基里 Valkyrie M3 鼠标（有线）<br>瓦尔基里 Valkyrie M3 Pro 鼠标（有线）<br>瓦尔基里 Valkyrie VK M5 EVO 鼠标<br>瓦尔基里 Valkyrie VK 99 Max V2 键盘<br>瓦尔基里 Valkyrie VK M1 PRO 鼠标<br>瓦尔基里 Valkyrie VK M2 鼠标<br>瓦尔基里 Valkyrie VK M3 鼠标<br>瓦尔基里 Valkyrie VK M5 PRO 鼠标<br>瓦尔基里 Valkyrie VK M3 Basic 鼠标<br>瓦尔基里 Valkyrie VK M5 鼠标 | HID 写读；HID Feature 写读 |
| 外星人 Alienware | 外星人 Alienware Pro Wireless 键盘 | HID Feature 写读 |
| 万灵竞记 WLmouse | 万灵竞记 WLmouse Huan 鼠标<br>万灵竞记 WLmouse Strider 鼠标<br>万灵竞记 WLmouse YING Magnesium 鼠标<br>万灵竞记 WLmouse Sword X 鼠标<br>万灵竞记 WLmouse 1K 接收器<br>万灵竞记 WLmouse Beast X Mini Pro 鼠标（36A7:A869）<br>万灵竞记 WLmouse Beast X V2 鼠标（无线）<br>万灵竞记 WLmouse Beast G 鼠标<br>万灵竞记 WLmouse Huan M 鼠标<br>万灵竞记 WLmouse Beast X Max 鼠标（有线）<br>万灵竞记 WLmouse Beast One Pro 鼠标<br>万灵竞记 WLmouse Beast X V2 鼠标（有线）<br>万灵竞记 WLmouse Beast Miao 鼠标<br>万灵竞记 WLmouse Beast X Pro 鼠标<br>万灵竞记 WLmouse Beast X 8K 鼠标<br>万灵竞记 WLmouse Beast X 4K（Gen.1）鼠标<br>万灵竞记 WLmouse Beast X Max 鼠标<br>万灵竞记 WLmouse Beast X Mini Pro 鼠标 | HID Feature 写读；HID 写读 |
| 威界 VXE | 威界 VXE R1 鼠标<br>威界 VXE V3 NK 鼠标<br>威界 VXE R1 Pro Max 鼠标<br>威界 VXE R1 SE+ 鼠标<br>威界 VXE MAD R 鼠标<br>威界 VXE MAD R Major Plus 鼠标<br>威界 VXE R1 Pro 鼠标<br>威界 VXE V1 耳机（C-Media 通道）<br>威界 VXE R1 SE+ 鼠标（373B:12DC）<br>威界 VXE V1 耳机（10D6:0016）<br>威界 VXE R1 SE+ 鼠标（1K 接收器）<br>威界 VXE R1 NK 鼠标（有线） | HID 写读 |
| 微软 Microsoft | 微软 Xbox 精英手柄 1 代<br>微软 Xbox 精英手柄 2 代 | WGI / XInput 系统电量 |
| 微星 MSI | 微星 MSI VERSA 300 Elite 无线鼠标<br>微星 MSI Clutch GM31 轻量无线鼠标<br>微星 MSI Clutch GM41 Lightweight Wireless 鼠标<br>微星 MSI FORGE GK600 TKL Wireless 键盘<br>微星 MSI VERSA 300 WIRELESS 鼠标<br>微星 MSI VERSA WIRELESS MLG 鼠标 | HID 写读 |
| 乌龟海岸 Turtle Beach | 乌龟海岸 Turtle Beach Stealth Pro 耳机<br>乌龟海岸 Turtle Beach Stealth 600 Gen 3 耳机<br>乌龟海岸 Turtle Beach Stealth 700X Gen 3 耳机<br>乌龟海岸 Turtle Beach Stealth 700PC Gen 3 耳机<br>乌龟海岸 Turtle Beach Stealth 700P Gen 3 耳机 | HID 写读 |
| 西伯利亚 XIBERIA | 西伯利亚 XIBERIA K03S Wireless 7.1 耳机<br>西伯利亚 XIBERIA DS 接收器（36F9:AA22）<br>西伯利亚 XIBERIA M7 鼠标<br>西伯利亚 XIBERIA T7 GT 耳机<br>西伯利亚 XIBERIA T7 耳机<br>西伯利亚 XIBERIA S21GS PRO 耳机<br>西伯利亚 XIBERIA K03S 耳机（C-Media 通道） | HID 写读 |
| 小米 Xiaomi | 小米 Xiaomi Gaming Mouse 2 鼠标<br>小米 Xiaomi Mi Mouse 4 Pro 鼠标<br>小米 Xiaomi MK71 Pro 键盘<br>小米 Xiaomi 无线鼠标（2717:5023） | HID 写读 |
| 血手幽灵 Bloody | 血手幽灵 Bloody R72 Ultra 鼠标<br>血手幽灵 Bloody R72 Pro 鼠标<br>血手幽灵 Bloody R73 Ultra 鼠标<br>血手幽灵 Bloody R73 Pro 鼠标<br>血手幽灵 Bloody R72 Ultra Duo 鼠标（3046）<br>血手幽灵 Bloody R72 Pro Duo 鼠标<br>血手幽灵 Bloody R73 Ultra Duo 鼠标<br>血手幽灵 Bloody R73 Pro Duo 鼠标<br>血手幽灵 Bloody R72 Ultra Duo3 鼠标<br>血手幽灵 Bloody R72 Pro Duo3 鼠标<br>血手幽灵 Bloody R73 Ultra Duo3 鼠标<br>血手幽灵 Bloody R73 Pro Duo3 鼠标<br>血手幽灵 Bloody R76 Ultra Duo3 鼠标<br>血手幽灵 Bloody R76 Pro Duo3 鼠标<br>血手幽灵 Bloody R72A2 Ultra 鼠标<br>血手幽灵 Bloody R72 Ultra3 鼠标（3082）<br>血手幽灵 Bloody R72 Pro3 鼠标<br>血手幽灵 Bloody R73 Ultra3 鼠标<br>血手幽灵 Bloody R73 Pro3 鼠标<br>血手幽灵 Bloody R76 Ultra3 鼠标<br>血手幽灵 Bloody R76 Pro3 鼠标<br>血手幽灵 Bloody R77 Ultra3 鼠标<br>血手幽灵 Bloody R73-61F Ultra 鼠标<br>血手幽灵 Bloody R73-61F Pro 鼠标<br>血手幽灵 Bloody R72 Ultra+60E 鼠标<br>血手幽灵 Bloody R72 Pro+60E 鼠标<br>血手幽灵 Bloody R72 Ultra3 鼠标（3165）<br>血手幽灵 Bloody R72 Ultra Duo 鼠标（3172） | HID 写读 |
| 因科特 Incott | 因科特 Incott G23 Pro 鼠标<br>因科特 Incott Ghero 鼠标<br>因科特 Incott G23 鼠标<br>因科特 Incott G24 鼠标<br>因科特 Incott Zero 鼠标 | HID Feature 写读 |
| 樱桃 CHERRY | 樱桃 CHERRY XTRFY 无线鼠标（0330 接收器）<br>樱桃 CHERRY PIXIU 75 Pokemon 键盘<br>樱桃 CHERRY PIXIU 98 键盘<br>樱桃 CHERRY MX 8.3 键盘<br>樱桃 CHERRY MX 8.2 TKL 键盘<br>樱桃 CHERRY MX 8.2 Xaga 键盘<br>樱桃 CHERRY MX 2.0S 键盘<br>樱桃 CHERRY MX 3.0S Pokemon 键盘<br>樱桃 CHERRY MX 3.0S Pro RGB 键盘<br>樱桃 CHERRY MX 10.1 键盘<br>樱桃 CHERRY M50 鼠标<br>樱桃 CHERRY MX 3.0S Wireless 键盘<br>樱桃 CHERRY MX-LP 2.1 Compact Wireless 键盘<br>樱桃 CHERRY MW 2300 鼠标<br>樱桃 CHERRY PIXIU75 键盘<br>樱桃 CHERRY MX 2.0S WL Pro 键盘<br>樱桃 CHERRY MW 5500 鼠标 | HID 写读；HID Feature 写读 |
| 游狼 G-Wolves | 游狼 G-Wolves WARG 8K 鼠标<br>G-Wolves HTX Mini Asym 鼠标（有线）<br>G-Wolves HTXU 鼠标（有线）<br>游狼 G-Wolves HTM Plus 鼠标<br>游狼 G-Wolves HSK Pro 2.0 鼠标<br>游狼 G-Wolves HTXU 鼠标<br>游狼 G-Wolves Fenrir Pro 鼠标<br>游狼 G-Wolves Lycan 鼠标<br>游狼 G-Wolves WARG 8K 鼠标（2.4G 接收器）<br>游狼 G-Wolves VUK 鼠标<br>游狼 G-Wolves HT-S2 鼠标<br>游狼 G-Wolves Fenrir Max 鼠标<br>游狼 G-Wolves HTS Ultra 鼠标<br>游狼 G-Wolves HTR 鼠标<br>游狼 G-Wolves Fenrir 鼠标<br>游狼 G-Wolves HT-S2 Pro 鼠标<br>游狼 G-Wolves HSK Pro 鼠标<br>游狼 G-Wolves HTX Mini 鼠标<br>游狼 G-Wolves HTS Plus 鼠标<br>游狼 G-Wolves HTX 鼠标<br>游狼 G-Wolves HSK Plus 鼠标<br>游狼 G-Wolves HSK Lite 鼠标<br>游狼 G-Wolves HTR Pro 鼠标<br>游狼 G-Wolves HSK Pro ACE 鼠标<br>游狼 G-Wolves HTS Plus ACE 鼠标<br>游狼 G-Wolves HTX ACE 鼠标<br>游狼 G-Wolves HSK Plus ACE 鼠标<br>游狼 G-Wolves HT-S ACE 鼠标 | HID 写读；HID Feature 写读 |
| 卓威 ZOWIE | 卓威 ZOWIE EC2-DW 鼠标<br>卓威 ZOWIE DW 无线鼠标<br>卓威 ZOWIE EC-CW 鼠标 | HID 写读 |
| AKG | AKG N9 Hybrid 耳机 | HID 写读 |
| Amazon | Amazon Luna 手柄 | 被动监听 |
| ARDOR GAMING | ARDOR GAMING Alpha 鼠标<br>ARDOR GAMING Impact PRO 鼠标<br>ARDOR GAMING Fury Plus 鼠标<br>ARDOR GAMING Prime 鼠标 | HID 写读；HID Feature 写读 |
| ASTRO | ASTRO A30 LIGHTSPEED 耳机<br>ASTRO A50 Gen 5 耳机<br>ASTRO A50 X 耳机<br>ASTRO A50 Gen 4 耳机<br>ASTRO A50 Gen 3 耳机<br>ASTRO A20 Wireless 耳机 | HID 写读 |
| CompX 公版 | CompX 公版 2.4G 通用鼠标（F553 接收器）<br>CompX 公版 2.4G 通用鼠标（F53C 接收器）<br>Chimera V2 无线鼠标<br>CompX 2.4G 有线鼠标（F511）<br>CompX 2.4G 无线接收器（F52D） | HID 写读 |
| CROCIRIS | CROCIRIS X7 8K 鼠标 | HID 写读 |
| Dark Project | Dark Project ME5 Pro 鼠标<br>Dark Project HS5 V2 耳机<br>Dark Project Novus 鼠标<br>Dark Project Nexus 鼠标 | HID 写读 |
| DEXP | DEXP GS Flare 鼠标 | HID 写读 |
| Endgame Gear | Endgame Gear OP1we 鼠标<br>Endgame Gear OP1w 4K 鼠标<br>Endgame Gear OP1w 4K v2 鼠标<br>Endgame Gear XM2w 4K 鼠标<br>Endgame Gear XM2w 4K v2 鼠标<br>Endgame Gear XM2we 鼠标 | HID Feature 写读 |
| ENDORFY | ENDORFY Viro Wireless 耳机<br>ENDORFY LIV Plus Wireless 鼠标<br>ENDORFY LIV Wireless 鼠标<br>ENDORFY LIX Plus Wireless 鼠标<br>ENDORFY Celeris 1800 键盘<br>ENDORFY Thock V2 TKL Wireless 键盘<br>ENDORFY Thock V2 Compact Wireless 键盘<br>ENDORFY Thock V2 75% Wireless 键盘<br>ENDORFY Thock V2 Wireless 键盘<br>ENDORFY 2.4G 无线接收器 | HID 写读 |
| EPOS | EPOS H3PRO Hybrid 耳机<br>EPOS GSP 670 耳机<br>EPOS GSA 70S 耳机<br>EPOS GTW 270 Hybrid 耳机<br>EPOS H3 Hybrid 耳机 | HID 写读 |
| Evision 方案 | Evision 方案 2.4G 键盘（WOB Rainy75 / Wave75 / 多彩 M618XSD 等）<br>CMK NX108 键盘<br>Evision 方案 无线键盘（50A0 接收器）<br>Evision 方案 无线键盘（50C1 接收器）<br>Evision 方案 无线键盘（50E5 接收器）<br>Evision 方案 无线键盘（5125 接收器）<br>Evision 方案 无线鼠标（2261 接收器）<br>Evision 方案 无线鼠标（227C 接收器）<br>Evision 方案 无线鼠标（222F 接收器）<br>Kondor SG7 鼠标<br>CB Umbra 鼠标<br>F18 无线鼠标<br>AZIO / ENDORFY / HATOR EVision 键盘 | HID 写读 |
| Fantech | Fantech Helios Go XD5 鼠标<br>Fantech Raigor 鼠标<br>Fantech KANATA Wireless WG9RD 鼠标<br>Fantech Raigor 通用 2.4G 鼠标<br>Fantech Helios Pro XD3 鼠标 | HID 写读 |
| FIFINE | FIFINE HT6 无线耳机 | HID 写读 |
| Finalmouse | Finalmouse UltralightX 鼠标<br>Finalmouse Starlight X 鼠标 | HID 写读 |
| Fractal Design | Fractal Design Scape 耳机 | HID 写读 |
| Genesis | Genesis Zircon 660 鼠标<br>Genesis Zircon 880 Pro 鼠标（有线） | HID 写读；HID Feature 写读 |
| GravaStar | GravaStar Mercury X 鼠标<br>GravaStar Mercury X Pro 鼠标（有线）<br>GravaStar 鼠标（F575）<br>GravaStar 鼠标（有线 F576）<br>GravaStar Mercury V75 Ultra 键盘<br>GravaStar S1 鼠标<br>GravaStar S1 Pro 鼠标<br>GravaStar R1 鼠标 | HID 写读 |
| HATOR | HATOR Quasar 3 PRO 鼠标<br>HATOR Quasar 3 Ultra 鼠标<br>HATOR Quasar 3 Ultima 鼠标<br>HATOR Pulsar 3 Ultra 鼠标<br>HATOR Pulsar 3 PRO 鼠标<br>HATOR Quasar 3WL 鼠标<br>HATOR Quasar 3UL 鼠标<br>HATOR HELLYBERRY HK75WL 键盘<br>HATOR 2.4G 无线键盘（A002）<br>HATOR 2.4G 无线键盘（A009）<br>HATOR Pulsar 3 鼠标<br>HATOR Pulsar 4 鼠标<br>HATOR Quasar 3 鼠标<br>HATOR Quasar 3S PRO 鼠标<br>HATOR Icefall Mecha TKL 键盘<br>HATOR Pulsar 鼠标 | HID 写读；HID Feature 写读 |
| Havit | Havit Houyi M4 Pro X 鼠标 | HID 写读 |
| Hitscan | Hitscan Hyperlight 鼠标（旧 8K 接收器）<br>Hitscan Hyperlight 鼠标<br>Hitscan Hyperlight X 鼠标<br>Hitscan Hyperlight N 鼠标 | HID 写读；HID Feature 写读 |
| iKF | iKF V11 Pro 耳机<br>iKF King G 耳机<br>iKF 影刺 Pro 耳机<br>iKF V11 Pro 2.0 耳机<br>iKF V11 Turbo 耳机 | HID 写读 |
| JBL | JBL Quantum 800 耳机<br>JBL Quantum 810 耳机<br>JBL Quantum 610 耳机<br>JBL Quantum 360 耳机<br>JBL Quantum 600 耳机<br>JBL Quantum 650 Wireless 耳机<br>JBL Quantum 910 Wireless 耳机<br>JBL Quantum TWS 耳机<br>JBL Quantum 350 Wireless 耳机 | HID Feature 读；HID 写读；被动监听 |
| Kreo | Kreo Anzu 鼠标 | HID 写读 |
| Kysona | Kysona M600 鼠标 | HID 写读 |
| 洛斐 Lofree | 洛斐 Lofree Hypace 鼠标<br>洛斐 Lofree Flow2 键盘<br>洛斐 Lofree Flow Lite84 键盘<br>洛斐 Lofree Hyzen 键盘 | HID 写读 |
| MAONO | MAONO PD200W 无线麦克风<br>MAONO DGM20W 无线麦克风 | HID 写读 |
| Ninjutso | Ninjutso Sora V2 有线鼠标<br>Ninjutso Sora V2 鼠标<br>Ninjutso Ten 鼠标<br>Ninjutso Ten Air 鼠标<br>Ninjutso Sora V3 鼠标<br>Ninjutso Sora V2 8K 鼠标 | HID Feature 写读；HID 写读 |
| NuPhy | NuPhy Air75 V2 键盘<br>NuPhy Halo75 V2 键盘<br>NuPhy Air96 V2 键盘<br>NuPhy WH80 键盘<br>NuPhy Node 100 LP 键盘<br>NuPhy Air65 V3 键盘<br>NuPhy EVO75s 键盘<br>NuPhy Kick75 键盘<br>NuPhy Air75 V3 键盘<br>NuPhy Halo75 Lite 键盘<br>NuPhy Halo96 Lite 键盘<br>NuPhy Halo65 Lite 键盘<br>NuPhy Air100 V3 键盘<br>NuPhy Node75 键盘<br>NuPhy Halo75 V2 键盘（19F5:1043）<br>NuPhy Halo96 V2 键盘 | HID 写读 |
| NVIDIA | NVIDIA SHIELD 手柄 | HID 写读 |
| Orbital | Orbital Pathfinder V1 鼠标<br>Orbital Pathfinder 1A 鼠标 | HID 写读 |
| Poly | Poly / Plantronics BT600 耳机 | HID 写读 |
| Press Play | Press Play ICARUS V2 Nearlink 鼠标 | HID 写读 |
| PWNage | PWNage Symm 3 鼠标<br>PWNage StormBreaker 鼠标<br>PWNage Trinity CF 鼠标 | HID 写读；HID Feature 写读 |
| RAWM | RAWM 接收器鼠标（通用）<br>RAWM Leviathan V4 鼠标<br>RAWM SA-MH01 鼠标<br>RAWM SA-SH01 鼠标<br>RAWM ES21 鼠标 | HID 写读 |
| Red Square | Red Square Airox SE 鼠标<br>Red Square Kiro 鼠标 | HID 写读 |
| ROCCAT 冰豹 | ROCCAT 冰豹 Kone Pro Air 鼠标<br>ROCCAT 冰豹 Kone XP Air 鼠标<br>ROCCAT 冰豹 Syn Max Air 耳机<br>ROCCAT 冰豹 Kone XP Air 鼠标（Turtle Beach 接收器） | HID 写读；HID Feature 读 |
| Royal Kludge / Bytech | Royal Kludge RK M3 鼠标<br>Royal Kludge MG6 Pro 鼠标<br>Royal Kludge RK987 键盘<br>Royal Kludge RK R65 键盘<br>Royal Kludge RK M87 有线键盘<br>Royal Kludge RK R75 键盘<br>Royal Kludge 2.4G 键盘接收器（E487）<br>Royal Kludge 2.4G 键盘接收器（E453）<br>Royal Kludge RK MG5 鼠标（有线）<br>Royal Kludge RK-M75 键盘<br>Royal Kludge RK R87 Pro 键盘<br>Royal Kludge RK T98 2.4G 键盘<br>Royal Kludge RK R99 键盘<br>Royal Kludge RK K99 键盘<br>Royal Kludge RK R87 Pro V2 键盘<br>Royal Kludge RK R98 Pro GT 键盘<br>Royal Kludge RK T87 键盘 | HID Feature 写读；HID 写读 |
| SKN | SKN 青鸟 75 键盘<br>SKN 青龙 4.0 键盘（362D:1313）<br>SKN 青鸟 75 HE 键盘<br>SKN 青龙 JT Ultra 8K 键盘<br>SKN 青龙 4.0 Ultra 8K 键盘<br>SKN 青龙 4.0 键盘<br>SKN 青龙 Ultra-Link 8K 键盘 | HID 写读 |
| Solakaka | Solakaka SM809 Pro 鼠标 | HID 写读 |
| SONiX 方案 | SONiX 方案 2.4G 键盘（RK R75 Pro / 狼蛛 F87ProV2D / AJAZZ MK87PRO 等）<br>RSQ 20055 2.4G 键盘<br>Lucky65 V2 键盘<br>Essential75 键盘<br>Spade65 QMK 键盘<br>W-SOFLE 键盘<br>CM81 Zeno 键盘<br>Vortex NS75 键盘<br>Linky87 键盘<br>Lucky65 V3 键盘<br>SONiX 方案 无线键盘（E406 接收器）<br>SONiX 方案 无线键盘（E421 接收器）<br>SONiX 方案 无线键盘（E50A 接收器）<br>SONiX 方案 无线键盘（E543 接收器）<br>EVO80 键盘<br>EVO75 键盘<br>Essential75W 键盘<br>Impact 80 JIS 键盘<br>Terra Nova 2.4G 键盘<br>Jiffy 75 LP 键盘<br>MMD KM40 键盘<br>Bread65 V2 键盘<br>HY64 V2 键盘<br>Rockfall 3 Wireless 键盘<br>ONIONITE87 键盘 | HID 写读 |
| Sprime | Sprime PM1 鼠标 | HID 写读 |
| Steam | Steam 控制器（2015 接收器）<br>Steam 控制器（2026 Puck） | 被动监听 |
| Stellar | Stellar 无线鼠标（3608 接收器） | HID 写读 |
| Teevo | Teevo Terra Pro 鼠标 | HID 写读 |
| TOGAR | TOGAR T9 键盘 | HID 写读 |
| Vancer | Vancer Akitsu Medium 鼠标 | HID Feature 写读 |
| VAXEE | VAXEE / ZYGEN 8K 接收器<br>VAXEE / ZYGEN 接收器<br>VAXEE AX Wireless 鼠标<br>VAXEE E1 Wireless 鼠标<br>VAXEE NP-01 Ergo Wireless 鼠标<br>VAXEE NP-01 Wireless 鼠标<br>VAXEE NP-01S Ergo Wireless 鼠标<br>VAXEE NP-01S V2 Wireless 鼠标<br>VAXEE NP-01S V3 Wireless 鼠标<br>VAXEE NP-01S Wireless 鼠标<br>VAXEE × Ninjutso Sora 鼠标<br>VAXEE XE V2 Wireless 鼠标<br>VAXEE XE Wireless 鼠标<br>VAXEE XE-S Wireless 鼠标<br>VAXEE XE-S-L Wireless 鼠标 | HID 写读 |
| VGN | VGN 蜻蜓 3 Pro Max 鼠标<br>VGN Y2 V2 Pro Max 鼠标<br>VGN F1 V2 Pro Max 鼠标<br>VGN 蜻蜓 3 Ultra 鼠标<br>VGN F1 V5 Ultra 鼠标<br>VGN F2 V2 Ultra 鼠标<br>VGN 蜻蜓 F1 Pro 4K 鼠标<br>VGN 蜻蜓 F1 Pro 有线鼠标<br>VGN 蜻蜓 F2 大师+ 鼠标<br>VGN 蜻蜓 F2 Pro Max 鼠标<br>VGN 蜻蜓 F1 SE 鼠标<br>VGN 蜻蜓 F2 Ultra+ 鼠标<br>VGN 大师三 鼠标<br>VGN 蜻蜓 F1 V2 Extreme 鼠标<br>VGN Falcon 3 Extreme 鼠标<br>VGN 蜻蜓 3 Pro 鼠标<br>VGN 蜻蜓 King 鼠标<br>VGN V98 Pro 键盘<br>VGN 蜻蜓 Dragonfly 3 Turbo 鼠标<br>VGN 蜻蜓 Dragonfly 3 Turbo+ 鼠标<br>VGN 蜻蜓 F1 V5 Turbo 鼠标<br>VGN 蜻蜓 Dragonfly 3 MINI Turbo 鼠标<br>VGN 蜻蜓 Dragonfly 3 MINI Turbo+ 鼠标<br>VGN 蜻蜓 F1 V5 Air Turbo 鼠标<br>VGN 蜻蜓 F1 V5 Air Turbo+ 鼠标<br>VGN 蜻蜓 Dragonfly 3 RT+ 鼠标<br>VGN 蜻蜓 F1 V5 Turbo+ 鼠标<br>VGN 北影 2.4G 键盘<br>VGN 蜻蜓 F1 鼠标<br>VGN Siren V2 耳机<br>VGN 蜻蜓 F1 无线鼠标（F50B 接收器）<br>VGN UFO Pro 鼠标<br>VGN UFO Ultra 鼠标<br>VGN Y2 Master 鼠标<br>VGN Y2 Pro Max 鼠标<br>VGN 蜻蜓 3 Master 鼠标（FB58 接收器）<br>VGN 蜻蜓 F2 MasterGT 鼠标<br>VGN 蜻蜓 3 MINI SE+ 鼠标<br>VGN 蜻蜓 3 Master 鼠标（1A05 接收器）<br>VGN 蜻蜓 3 MasterGT 鼠标<br>VGN 蜻蜓 Y2 V2 MasterGT 鼠标<br>VGN 蜻蜓 F2 Turbo 鼠标<br>VGN 蜻蜓 F2 Turbo+ 鼠标<br>VGN 蜻蜓 F1 V2 SE+ 鼠标<br>VGN 蜻蜓 Y2 V2 Pro 鼠标<br>VGN 蜻蜓 Y2 V2 Plus 鼠标<br>VGN 蜻蜓 F1 V2 Pro 鼠标<br>VGN 蜻蜓 F1 V2 SE 鼠标<br>VGN V98Pro V3 有线键盘<br>VGN V87 V2 有线键盘<br>VGN 蜻蜓 Dragonfly3 SE 鼠标<br>VGN 蜻蜓 F1 Moba 鼠标<br>VGN 蜻蜓 F1 Pro 鼠标<br>VGN 蜻蜓 F1 Pro Max 鼠标<br>VGN Y2 鼠标<br>VGN OMNISOUND 周听 Pro 耳机 | HID Feature 写读；HID 写读 |
| WAIZOWL | WAIZOWL OGM 鼠标<br>WAIZOWL OGM Cloud XS 鼠标 | HID 写读 |
| WOB / PMO | WOB Rainy 75 键盘<br>WOB Wave75 键盘<br>WOB Zen65 RGB 键盘<br>WOB WOBKEY Rainy S1 无线鼠标<br>PMO Moon75 键盘<br>PMO / WOBKEY Aurora 80 键盘<br>PMO P75 键盘<br>PMO Wave 75 键盘<br>PMO 80 键盘<br>WOB Rainy75 V2 键盘<br>WOBKEY Rainy98 键盘 | HID 写读；HID Feature 写读；被动监听 |
| Zaopin | Zaopin ZPW MAX 8K 鼠标<br>Zaopin Z2 Mini 鼠标 | HID 写读 |
| Zenith | Zenith Pro 鼠标（有线） | HID 写读 |
| SCUF | SCUF Nemesis Pro 手柄<br>SCUF Nemesis Pro 8K 手柄 | HID 写读 |
| GAMEBOOSTER | GAMEBOOSTER GB-WM18W 鼠标<br>GAMEBOOSTER GPW-II 鼠标<br>GAMEBOOSTER EGA M15 鼠标 | HID 写读 |
| FURYCUBE | FURYCUBE F1 鼠标<br>FURYCUBE F1 Pro 鼠标<br>FURYCUBE F3 鼠标<br>FURYCUBE G3 鼠标<br>FURYCUBE G9 鼠标<br>FURYCUBE G9 Pro 鼠标<br>FURYCUBE G13S 鼠标<br>FURYCUBE G11 鼠标 | 被动监听；HID 写读 |
| SXS | SXS W909 鼠标<br>SXS W908 鼠标 | HID 写读 |
| Cosmic Byte | Cosmic Byte Aether 鼠标 | 被动监听 |
| 竹林鸟 ZhuAudio | 竹林鸟 ZhuAudio ZG4 耳机 | HID 写读 |
| 杜伽 DURGOD | 杜伽 DURGOD K330W 键盘 | 被动监听 |
| 撼讯 PowerColor | 撼讯 PowerColor ALPHYN AM10 鼠标 | HID 写读 |
| C-Media 方案 | Crave Pro Wireless 耳机 | HID 写读 |
| Ducky / Varmilo | Ducky One X 键盘<br>Ducky 无线键盘（3233:001A）<br>Ducky One X Mini 键盘<br>Varmilo 无线键盘接收器（3783:9001） | HID 写读 |
| IO by Red Square | IO Nova SE 鼠标<br>IO by Red Square Aurora Pro 鼠标<br>IO by Red Square Graphite 2 Pro Wireless 耳机<br>IO by Red Square Custom 68 键盘<br>IO by Red Square Graphite 2 Pro 耳机（C-Media 通道） | 被动监听；HID 写读；HID Feature 读 |
| 惠普 HP | 惠普 HP Engineer 1 鼠标<br>惠普 HP 330 Combo 鼠标<br>惠普 HP 150 无线鼠标<br>惠普 HP M290 鼠标 | HID 写读 |
| 联想 Lenovo | 联想 Lenovo 无线 VoIP 耳机<br>联想 Lenovo 小新 K5 Pro 键盘<br>联想 Lenovo MK9 Pro 鼠标<br>联想 Lenovo KN210 鼠标<br>联想 Lenovo 无线鼠标（Sinowealth 接收器） | HID Feature 写读；HID 写读 |
| 绿联 UGREEN | 绿联 UGREEN 无线鼠标（2B89:0043）<br>绿联 UGREEN MU006 鼠标 | HID 写读 |
| 米物 MIIIW | 米物 MIIIW 无线鼠标（3044:EAC6） | HID 写读 |
| 荣耀 HONOR | 荣耀 HONOR 无线鼠标（339B:4702） | HID 写读 |
| 双飞燕 A4Tech | 双飞燕 A4Tech 无线鼠标（09DA:0025） | HID 写读 |
| Armaggeddon | Armaggeddon GMK-100 鼠标 | HID 写读 |
| ELECOM | ELECOM Silent 键盘<br>ELECOM Precisionist 鼠标 | HID 写读 |
| EVGA | EVGA X20 鼠标 | HID Feature 写读 |
| EXX | EXX 8K 鼠标<br>EXX Alpha 6 鼠标 | HID 写读 |
| Firewing | Firewing K81 鼠标 | HID 写读 |
| HELLYBERRY | HELLYBERRY HM47 鼠标 | HID 写读 |
| Higround | Higround 无线鼠标 | HID Feature 写读 |
| HyeKu | HyeKu 键盘 | HID 写读 |
| Lethal Gaming Gear | Lethal Gaming Gear LA-1 鼠标 | HID 写读 |
| Nacon | Nacon GM-190 鼠标 | HID 写读 |
| Niceboy | Niceboy MW400 鼠标 | HID 写读 |
| Noir | Noir M2 Pro 鼠标 | HID Feature 写读 |
| Rexus | Rexus QZ10 鼠标 | HID 写读 |
| Semico 方案 | Semico 方案 USB Gaming Keyboard 键盘（1A2C:A047）<br>Semico 方案 2.4 Wireless Device 键盘（1A2C:8FF0） | HID 写读 |
| TRIAINA | TRIAINA 8K 鼠标 | HID 写读 |
| Trust | Trust GXT 929 HELOX 鼠标<br>Trust VAIYA 键盘<br>Trust REDEX V2 鼠标 | HID 写读；HID Feature 写读 |
| Vandrox | Vandrox Rush 鼠标 | HID 写读 |
| YJX 方案 | YJX 方案 无线鼠标（A8A8:3355） | HID 写读 |
| 华为 HUAWEI | 华为 HUAWEI Mouse GT 鼠标<br>华为 HUAWEI Mouse CD28S 鼠标<br>华为 HUAWEI 无线鼠标（10E5）<br>华为 HUAWEI Mouse HH26K 鼠标<br>华为 HUAWEI CD26-R 鼠标<br>华为 HUAWEI Mouse CD26 SE 鼠标 | HID 写读 |
| 玄熊猫 MpandaMouse | 玄熊猫 MpandaMouse 4K 鼠标<br>玄熊猫 MpandaMouse Ultra 4K 鼠标<br>玄熊猫 MpandaMouse P1 鼠标（369B:00B3）<br>玄熊猫 MpandaMouse P1 鼠标（3554:F5A9） | HID 写读 |
| AGM | AGM535R 鼠标 | HID 写读 |
| Cougar | Cougar Revenger Pro 8K 鼠标（有线） | HID 写读 |
| IPI PIAO | IPI PIAO 88 Pro 鼠标（有线） | HID Feature 写读 |
| iRocks | iRocks M31R 鼠标<br>iRocks M49R 鼠标 | HID 写读 |
| LORGAR | LORGAR KBP70TKLW 键盘 | HID 写读 |
| Motospeed | Motospeed X6 鼠标 | HID 写读 |
| SPC Gear | SPC Gear LIX Plus Wireless 鼠标 | HID 写读 |
| Studio Pro | Studio Pro WHG03P 鼠标 | HID 写读 |
| Teevolution | Teevolution Terra Pro 系列鼠标 | HID 写读 |
| VortexSeries | VortexSeries IGNIX F3 Pro 鼠标 | 被动监听 |
| 宏碁 Acer | 宏碁 Acer OMR404 鼠标 | HID Feature 写读 |
| 英菲克 Inphic | 英菲克 Inphic IN10R MAX 鼠标<br>英菲克 Inphic IN10 MAX 鼠标<br>英菲克 Inphic IN6 SE 鼠标<br>英菲克 Inphic IN9 鼠标<br>英菲克 Inphic IN9 Pro 鼠标<br>英菲克 Inphic IN9 SLE 鼠标 | 被动监听；HID Feature 写读；HID 写读 |
| AQIRYS | AQIRYS Polaris Wireless 鼠标 | HID 写读 |
| Ironcat | Ironcat One Pro 鼠标 | HID 写读 |
| Lemokey | Lemokey 1K Link 接收器（QMK 键盘） | HID 写读 |
| MADLIONS | MADLIONS MAD60 键盘<br>MADLIONS MAD G 鼠标 | HID 写读 |
| MageGee | MageGee Light87 键盘 | HID 写读 |
| RAKK | RAKK Kaptan 鼠标 | HID Feature 写读 |
| WEIKAV | WEIKAV NUT65 键盘<br>WEIKAV MAX102 键盘<br>WEIKAV NUT108 键盘<br>WEIKAV NUT75 键盘<br>WEIKAV NUT87 键盘<br>WEIKAV VEGA108 键盘<br>WEIKAV NUT21 键盘 | HID 写读 |
| Xtrfy | Xtrfy M4 RGB Wireless 鼠标<br>Xtrfy M8W 鼠标 | HID 写读 |
| Yunzii | Yunzii B87 键盘 | HID 写读 |
| 旋刚 Sharkoon | 旋刚 Sharkoon SGM50W 鼠标 | HID 写读 |
| Lunacy | Lunacy Louder 耳机<br>Lunacy One 鼠标 | HID 写读 |
| MAMBASNAKE | MAMBASNAKE M3 鼠标 | 被动监听 |
| 戴灵 DaiLing | 戴灵 DaiLing G3 耳机<br>戴灵 DaiLing G4 耳机 | HID 写读 |
| 贱驴 JamesDonkey | 贱驴 JamesDonkey A3 HE 键盘 | HID 写读 |
| CIDOO | CIDOO QK104 Pro 键盘<br>CIDOO QK61 键盘<br>CIDOO QK75 键盘 | HID 写读 |
| EPOMAKER | EPOMAKER P75 键盘<br>EPOMAKER Galaxy100 键盘<br>EPOMAKER TIDE 75 键盘 | HID 写读 |
| iLovbee | iLovbee B98 键盘 | HID 写读 |
| IQUNIX | IQUNIX 无线键盘接收器（320F:5048）<br>IQUNIX EV63 键盘（3869:63E1）<br>IQUNIX EV63 键盘（3869:7C18）<br>IQUNIX Q101 MS 鼠标<br>IQUNIX ITX Pro 耳机<br>IQUNIX Q101 鼠标 | HID 写读 |
| Kensington | Kensington SlimBlade Pro 鼠标（未实机验证） | HID 写读 |
| Lomz | Lomz Clear W 耳机 | HID 写读 |
| Meletrix | Meletrix Zoom75 键盘（6D66:8888）<br>Meletrix Zoom64 键盘<br>Meletrix Zoom75 键盘（1EA7:CED3） | HID 写读 |
| 魔极客 MonsGeek | 魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C2）<br>魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C5）<br>魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4D2）<br>魔极客 MonsGeek M2 V5 VIA 键盘 | HID 写读 |
| Qwertykeys | Qwertykeys QK80 MK2 键盘 | HID 写读 |
| REKT | REKT Hiro 60 键盘 | HID 写读 |
| WALLHACK | WALLHACK M-001 鼠标 | HID 写读 |

表中 199 个品牌行、1499 个型号条目；设备页「设备列表」的设备库共 1558 项（1499 款型号 + 59 项具名通用通道）。完整电量来源、未纳入范围与统计见 `全部支持设备.md`。

部分键盘与鼠标共用公版接收器 VID/PID，软件会先读取会话 ACK 型号码，再选择对应协议；也可以在添加设备窗口的型号选择器中手动指定型号，或点击「测试反馈」生成日志排查识别问题。需要新增或覆盖协议时，可将外置协议 JSON 放入 `device_profiles` 目录（`schema_version = 1`）。

</details>

## 检查更新与发布清单

设置页「关于」卡片提供「检查更新」胶囊：每次启动自动检查一次，仅「更新频率」设为「从不」时跳过，不受所选时间间隔影响；运行中再按「更新频率」（每6小时 / 每12小时 / 每天）定期检查，也可随时手动检查。发现新版本后，总览页「添加设备」左侧会出现更新提示胶囊（仅发现更新后出现），点击跳到设置页最下方的「关于」条目；托盘图标存在且可见时闪烁提示一次（沿用托盘的闪烁样式与时长设置）。检查优先读取 `https://github.com/xuexinxs/VXE/releases/latest/download/latest.json`，静态清单 404 / 不可用时回退 GitHub API `/repos/xuexinxs/VXE/releases/latest`。检查与下载走 WinHTTP（尝试跟随系统代理），只允许 HTTPS 与固定主机白名单（`github.com`、`api.github.com`、`objects.githubusercontent.com`、`release-assets.githubusercontent.com`），最多 5 次重定向、下载上限 64 MB，User-Agent 为 `VXE/<版本>`，不发送设备信息或遥测。

发现新版本后，下载到 exe 同目录的 `VXE.update.exe`，核对大小与 SHA-256（来自 `latest.json`、API 资产 `digest` 或 `SHA256SUMS.txt`；拿不到可验证 SHA-256 时不会下载安装，并提示前往发布页）。校验通过后按「旧 `VXE.exe` → `VXE.exe.old` → 写入新版 `VXE.exe` → 启动新版 → 旧进程退出」替换，任意一步失败自动回滚并提示；下次启动会清理遗留的 `VXE.exe.old` / `VXE.update.exe`。重启后新版首次打开设置页会显示「已更新」面板与本次更新说明。更新状态单独保存在 exe 同目录的 `update-state.json`（跳过版本、上次检查信息、待确认的成功记录），不写入设备配置。`target/debug`、`target/release` 或调试构建不提供应用内下载替换，只保留「前往发布页」。

发布每个 GitHub Release 时需同时上传三个文件：`VXE.exe`、`latest.json`、`SHA256SUMS.txt`。Release 编译完成后生成清单：

```powershell
# 把新编译的 target/release/VXE.exe 复制为 release/VXE.exe 后执行
powershell -File scripts/release-manifest.ps1 -Version v3.7.5 -Notes "新增 X 系列鼠标支持"
# 多条更新说明（每行一条）：
powershell -File scripts/release-manifest.ps1 -Version v3.7.5 -NotesPath notes.txt
```

脚本会从 `release/VXE.exe` 计算大小与 SHA-256，写出 `release/latest.json`（`version` / `url` / `size` / `sha256` / `notes`，可选 `published_at`）与 `release/SHA256SUMS.txt`。多个更新说明可写成多行文本传给 `-NotesPath notes.txt`。

## 项目参考

| 项目 | 参考内容 |
|---|---|
| [atk-battery-tray](https://github.com/su1073033508-ops/atk-battery-tray) | 项目灵感来源：托盘常驻、快速查看无线设备电量的产品方向 |
| [XBatteryStatus](https://github.com/JinShichang/XBatteryStatus) | 低电量通知参考：提醒弹窗的出现时机、视觉层次与电量呈现方式 |
