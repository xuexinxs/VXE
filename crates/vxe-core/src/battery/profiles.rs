//! 设备协议注册表（schema_version = 1 的 JSON 规范）。
//!
//! 一个 profile 只描述「怎么读」，不描述「是哪只设备」——设备身份（vid/pid）在
//! config.json 的 devices 里。换同协议型号只改 config，换协议只加 JSON。
//!
//! 内置 profile 用 JSON 常量（随二进制打包，永远不丢）；外置 profile 放
//! `device_profiles/*.json`，同 id 整体覆盖内置，新 id 追加，`enabled:false` 移除。
//!
//! 需要保持的行为细节（不要「顺手修正」）：
//! - `schema_version` 只接受 1；
//! - `response.status.offset` / `response.charging.offset` 默认 `None`（**不是** 2 / 7）；
//! - `scale: 0` 被 `or 1.0` 吞掉按 1.0，而 `scale: "0"` 仍报「不能为 0」；
//! - `require_pid_hit` 命名遗留，含义与字面相反，本模块只忠实保存该布尔值，
//!   反向用法在 `hid` 挑接口时体现；
//! - 同 id 整体覆盖，外置没写的字段回落默认值，不继承内置值。

use super::DeviceSpec;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_PROFILE: &str = "vxe-v3-nk";

/// 内置协议：`vxe-v3-nk` 为原始内置定义；
/// 其余为社区开源项目实测/公开协议整理（2.4G-battery-viewer / mouse-battery-monitor / GearPower）。
const BUILTIN_JSON: &str = r#"
{
  "atk-a87-pro": {
    "id": "atk-a87-pro",
    "label": "艾泰克 ATK A87 Pro 键盘",
    "vendor": "艾泰克 ATK",
    "keywords": "A87 PRO keyboard 键盘 ATK Pro",
    "notes": "协议事实来源 FerrisPulse a916c657c18034a30300dd08b33c6c192c86fb06 src/Hardware/AtkA87ProHelper.cs。373B:111F FF60:0061，33B Output/Input；02 96 24 联合校验；0电量且0状态为休眠帧。仅查询，不含设置命令；本地尚未真实硬件验收。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "111F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 02 96 24",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 33,
      "exact_length": 33,
      "markers": [
        [
          1,
          2
        ],
        [
          2,
          150
        ],
        [
          3,
          36
        ]
      ],
      "level": {
        "offset": 4
      },
      "charging": {
        "offset": 5,
        "mask": 1,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-cloud-iii-s-02cc": {
    "id": "hyperx-cloud-iii-s-02cc",
    "label": "极度未知 HyperX Cloud III S / Stinger 3 耳机",
    "vendor": "极度未知 HyperX",
    "keywords": "Cloud III S 02CC 06BE Stinger 3 03C6 耳机 HyperX Receiver",
    "notes": "协议事实来源 HyperBatteryMonitor 999d40bc1502d6e932c5c3df4e6a32d5f00c7158 Devices/Cloud3SAlternateReceiverDevice.cs；ferloom（GPL-3.0，仅取事实）补充 03F0:06BE/03C6 同一应答；battery-hub 2.1.4（table.js）补：selector 06 回包 [6..8] 全零视为无读数/休眠；新增充电查询 selector 48（0C 02 03 01 00 48，回包 [6]：1=充电，2=满/非充）。精确03F0:02CC/06BE/03C6、01C0:0001。仅查询，只读；VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "02CC",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "06BE",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "03C6",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "01BF",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "01C5",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0FAE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x01C0",
      "usage": "0x0001"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0C 02 03 01 00 06",
      "read_matching": true,
      "steps": [
        {
          "action": "write",
          "payload_hex": "0C 02 03 01 00 06",
          "wait_ms": 30
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              12
            ],
            [
              1,
              2
            ],
            [
              2,
              3
            ],
            [
              5,
              6
            ]
          ],
          "wait_ms": 0
        },
        {
          "action": "write",
          "payload_hex": "0C 02 03 01 00 48",
          "optional": true
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              12
            ],
            [
              5,
              72
            ]
          ],
          "optional": true,
          "wait_ms": 0
        }
      ]
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          12
        ],
        [
          1,
          2
        ],
        [
          2,
          3
        ],
        [
          5,
          6
        ]
      ],
      "level": {
        "offset": 6,
        "frame": 0
      },
      "charging": {
        "offset": 6,
        "frame": 1,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rainy75-keyboard": {
    "schema_version": 1,
    "label": "WOB Rainy 75 键盘",
    "vendor": "WOB",
    "keywords": "Rainy 75 WOB 键盘",
    "notes": "来源 ferloom evision.rs（#1056/#1061 车主 frames、#1034 0% 误报、#1272 请求帧被当键击）与 LargeAkon：320F:5088 接收器 / 320F:5055 有线，FF1C:0092 64B 报告 04；慢协议请求固定 04 20 00 1A 06（seq/校验 0x0020、arg=6），20 秒窗口每 1.5 秒重发，每次发送前要求系统空闲 ≥500ms；回包长度≥10、[0]=04、[1..2]=20 00、[3]=1A、[5]=[6]=0、[7]=0（非 0 休眠或错误直接丢弃）；回显（[8]=0 且 [9]=0）丢弃；慢路径电量 [8] 必须 1..=100（0 不算有效），[9] 状态 ≤2（0 电池、1/2 充电）；慢读在后台线程缓存，成功非充电 10 分钟再问、充电或无应答 2 分钟重试、连续失败 2 次后拉长到 10 分钟退避（不永久停试）、保留约 1 小时。与 VGN V98 Pro 共用 VID/PID，添加时需由用户按型号选择。上游仅有车主帧、未实机验证；VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "5055",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 20 00 1A 06",
      "out_len": 64,
      "in_len": 64,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          4
        ],
        [
          1,
          32
        ],
        [
          2,
          0
        ],
        [
          3,
          26
        ],
        [
          5,
          0
        ],
        [
          6,
          0
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "vxe-v3-nk": {
    "schema_version": 1,
    "label": "威界 VXE V3 NK / R1 · 艾泰克 ATK 烈空 U2 Nearlink 鼠标",
    "keywords": "VXE V3 蜻蜓 V3 Dragonfly R1 Nearlink 星闪 NANO 鼠标 NK",
    "vendor": "威界 VXE",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实）与 HaloBattery：接收器 373B:10C9（ferloom 通用 ATK mouse，HaloBattery 在 A9 SE 实测，Techxey 在 U2 Plus NK 实测，U2 SE/U2 未单独确认）、373B:111A（ferloom 源码注释 U2 Ultra 实测）、373B:126C（Techxey U2 Plus NK 有线，充电状态未实测）；17 字节报文应答，resp[6]=电量，resp[7]!=0 为有线/充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": "10C7"
      },
      {
        "vid": "373B",
        "pid": "111A",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "126C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 7,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "atk-vxe-nordic54": {
    "schema_version": 1,
    "label": "艾泰克 ATK / 威界 VXE Nordic 54 鼠标",
    "vendor": "艾泰克 ATK / 威界 VXE",
    "notes": "来源 2.4G-battery-viewer 实测：usage 0xFF05，Report 0x08；回包 resp[1]=0x72、resp[5]=0x07，电量 resp[7]。设备休眠时无应答，动一下鼠标再试。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1216",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1155",
        "wired_pid": "1154"
      },
      {
        "vid": "373B",
        "pid": "124F",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12F5",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11DC",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12CD",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11DB",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1264",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1224",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1263",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1223",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1305",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1312",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12DC",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "129E",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "133F",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "124C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 7D 72 02 00 01 07 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 8,
      "status": {
        "offset": 1,
        "ok_values": [
          114
        ]
      },
      "level": {
        "offset": 7,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "ATK VXE 无线鼠标 Nordic 54"
  },
  "vaxee-3057": {
    "schema_version": 1,
    "label": "VAXEE / ZYGEN 鼠标",
    "vendor": "VAXEE",
    "notes": "来源 mouse-battery-monitor VAXEE.md 实测协议：Report 0x0E，命令 0x0B 读电量，回包 offset5 = 0..20 档（×5 = 百分比）。充电需另一命令 0x10，本协议未含。",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1001",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1002",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "0005",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "2001",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1003",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1004",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1005",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1006",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1007",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1008",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1009",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1010",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1011",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1012",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1013",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "2002",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1015",
        "wired_pid": ""
      },
      {
        "vid": "3057",
        "pid": "1014",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": "0x01",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0E A5 0B 01 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 6,
      "status": {
        "offset": 2,
        "ok_values": [
          11
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 20,
        "scale": 5,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "VAXEE ZYGEN 无线鼠标"
  },
  "asus-rog-pelta": {
    "schema_version": 1,
    "label": "华硕 ROG PELTA / DELTA II 耳机",
    "keywords": "ROG DELTA II PELTA 耳机 华硕",
    "vendor": "华硕 ROG",
    "notes": "来源 GearPower（g-helper 协议）、ferloom rog_pelta.rs、HaloBattery AsusProvider 与 vigil-watt asus-rog.md（仅取协议事实）：64B 输出 CC 12 07，回包 [6] 电量；CC 12 08 回包 [5] 1=充电、0=未充，充电查询失败只置未知不丢电量；Delta II 1AFA/1D41 部分固件 07 读不到电量时回退 CC 12 09（回包 [5] 电量）；回包 [1..2] 或 [5..6] 为 FF AA 表示休眠/NAK，读取时跳过 CC 12 0E/09 等推送事件帧。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1B84",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B82",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AFA",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D41",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E6B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "write_mode": "set_output_report",
      "out_len": 64,
      "in_len": 64,
      "steps": [
        {
          "action": "write",
          "payload_hex": "CC 12 07",
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              204
            ],
            [
              1,
              18
            ],
            [
              2,
              7
            ],
            [
              3,
              0
            ],
            [
              4,
              0
            ]
          ],
          "optional": true
        },
        {
          "action": "write",
          "payload_hex": "CC 12 09",
          "wait_ms": 60,
          "when": "level_missing"
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              204
            ],
            [
              1,
              18
            ],
            [
              2,
              9
            ],
            [
              3,
              0
            ],
            [
              4,
              0
            ]
          ],
          "optional": true,
          "when": "level_missing"
        },
        {
          "action": "write",
          "payload_hex": "CC 12 08",
          "wait_ms": 60,
          "optional": true,
          "when": "level_known"
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              204
            ],
            [
              1,
              18
            ],
            [
              2,
              8
            ],
            [
              3,
              0
            ],
            [
              4,
              0
            ]
          ],
          "optional": true,
          "when": "level_known"
        }
      ]
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 0,
        "ok_values": [
          204
        ]
      },
      "level": {
        "offset": 6,
        "frame": 0,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "fallback": {
          "offset": 5,
          "frame": 1
        }
      },
      "charging": {
        "offset": 5,
        "frame": 2,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "mchose-kb": {
    "schema_version": 1,
    "label": "迈从 G75 Pro / Z75S / K99 / GX87 / G75 键盘",
    "vendor": "迈从 MCHOSE",
    "keywords": "迈从 G75 MCHOSE G75 Z75S K99 GX87 键盘 Pro",
    "notes": "同族接收器共用帧：回包 13 4A 01 00 02…，电量 offset 5、offset 6=16 充电；会话 ACK 型号码分流（K98=0x0212、F99=0x0158），读协议相同。05AC:024F 是 K99 2.4G 接收器（型号码 0x0077）：read_matching 下 PID 必须在 known_ids 里才会被读取，故列入；自动归属仍按 for_ids 字典序取 aula-f108，不影响其它 05AC:024F 品牌。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "01BB",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "201B",
        "wired_pid": ""
      },
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "lingbao-k98": {
    "schema_version": 1,
    "label": "凌豹 LEOBOG K98 键盘",
    "vendor": "凌豹 Lingbao",
    "keywords": "凌豹 K98 LINGBAO K98 键盘",
    "notes": "同族接收器共用帧：回包 13 4A 01 00 02…，电量 offset 5、offset 6=16 充电；会话 ACK 型号码分流（K98=0x0212、F99=0x0158），读协议相同。",
    "model_code": 530,
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "aula-f99": {
    "schema_version": 1,
    "label": "狼蛛 AULA F99 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA F99 Pro 狼蛛 F99 键盘",
    "notes": "同族接收器共用帧：回包 13 4A 01 00 02…，电量 offset 5、offset 6=16 充电；会话 ACK 型号码分流（K98=0x0212、F99=0x0158），读协议相同。",
    "model_code": 344,
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2712",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "leobog-hi75c": {
    "schema_version": 1,
    "label": "莱奥伯格 LEOBOG Hi75c Pro / HI98PRO 键盘",
    "vendor": "莱奥伯格 LEOBOG",
    "keywords": "LEOBOG 凌咖 Hi75c HI98PRO 键盘 Pro",
    "notes": "同族接收器共用帧：回包 13 4A 01 00 02…，电量 offset 5、offset 6=16 充电；会话 ACK 型号码分流（K98=0x0212、F99=0x0158），读协议相同。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-beiying-kb": {
    "schema_version": 1,
    "label": "莱奥伯格 LEOBOG Hi87 / X98 Pro 键盘",
    "vendor": "VGN",
    "keywords": "VGN 北影 beiying 键盘 2.4G",
    "notes": "同族接收器共用帧：回包 13 4A 01 00 02…，电量 offset 5、offset 6=16 充电；会话 ACK 型号码分流（K98=0x0212、F99=0x0158），读协议相同。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "024F",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "027F",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "027B",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A01",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A02",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "02D7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "taidu-tsg809": {
    "schema_version": 1,
    "label": "钛度 TSG809 / HJSDZHI S1-V2 鼠标",
    "keywords": "TSG809 HJSDZHI S1-V2 YJX-CHIP 钛度 TAIDU 鼠标",
    "vendor": "钛度 TAIDU",
    "notes": "来源 Voltide（TAIDU 官方 WebHID 驱动逆向）：65 字节 00 55 30 A5 0B 2E 01 01 01；回包 00 AA 30…，电量 offset 9，offset 10 = 1 充电。官方驱动同时接受 A8A5/A8A4/3A37 三族 VID，FF01/0x10 集合。取代 GearPower 的 F0 ED 01 稿。",
    "known_ids": [
      {
        "vid": "A8A5",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "A8A4",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "3A37",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "2010",
        "wired_pid": ""
      },
      {
        "vid": "04E8",
        "pid": "7021",
        "wired_pid": ""
      },
      {
        "vid": "A8A6",
        "pid": "3353",
        "wired_pid": ""
      },
      {
        "vid": "A8A8",
        "pid": "3355",
        "wired_pid": ""
      },
      {
        "vid": "A8A4",
        "pid": "2266",
        "wired_pid": ""
      },
      {
        "vid": "1209",
        "pid": "3A88",
        "wired_pid": ""
      },
      {
        "vid": "1209",
        "pid": "5A87",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x10",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 30 A5 0B 2E 01 01 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 11,
      "status": {
        "offset": 1,
        "ok_values": [
          170
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "when_charging": 1
      }
    }
  },
  "vgn-dragonfly3": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 Dragonfly3 SE 鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 Dragonfly3 SE 鼠标",
    "notes": "与钛度同 YJX 帧族：00 55 30 A5 0B 2E 01 01 01；回包电量 offset 9、offset 10=1 充电。391D:1A01。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A01",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x10",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 30 A5 0B 2E 01 01 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 11,
      "status": {
        "offset": 1,
        "ok_values": [
          170
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "atk-z87-keyboard": {
    "schema_version": 1,
    "label": "艾泰克 ATK Z87 系列键盘",
    "vendor": "艾泰克 ATK",
    "notes": "来源 atk-battery-tray 实测：usage 0xFF1C，64 字节 04 11 00 1A，电量 resp[8]；休眠时回显变 04 11 00 FF（resp[3]=0xFF、电量清零），status 校验自动排除休眠帧。同协议适用于 373B:1012 等 ATK 键盘。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1012",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "305F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 11 00 1A",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 9,
      "status": {
        "offset": 3,
        "ok_values": [
          26
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "ATK Z87 系列键盘"
  },
  "atk-a9-air": {
    "schema_version": 1,
    "label": "艾泰克 ATK A9 Air 大师+ 鼠标",
    "vendor": "艾泰克 ATK",
    "notes": "来源 Voltide 实测（CompX/Nordic 家族，与 VXE V3 NK 同协议）：17 字节 08 04 + 14x00 + 49；resp[2]=0 状态，resp[6]=电量，resp[7]=1 充电。设备休眠不回话，动一下鼠标再试。373B:1278。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1278",
        "wired_pid": "1293"
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "A9 Air 大师+ CompX ATK 艾泰克 鼠标"
  },
  "imecoo-p1": {
    "schema_version": 1,
    "label": "魅谷 IMECOO P1 鼠标",
    "vendor": "魅谷 IMECOO",
    "notes": "来源 Voltide 实测（CompX 家族同帧）：17 字节 08 04 + 14x00 + 49；resp[2]=0 状态，resp[6]=电量，resp[7]=1 充电。WriteFile 可用。3554:FB34。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB34",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "IMECOO P1"
  },
  "asus-rog-omni-kbd": {
    "schema_version": 1,
    "label": "华硕 ROG Omni 接收器 键盘通道（配对表识别）",
    "vendor": "华硕 ROG",
    "notes": "来源 HaloBattery AsusProvider.Omni.cs/Protocol.cs、ferloom rog_omni.rs、krisgfx9 rog.cpp、MyFinder asus_azoth.py：0B05:1ACE Omni 接收器 MI_02 三集合——col01 FF02:0001 report 1 发 01 A0 00 00 读配对表（自 byte5 起每 4 字节一槽，小端 PID，0 结束）；col02 FF00:0001 report 2 发 02 12 01 读键盘电量（offset 6，Falchion 系 11，charging offset 9 == 1，FF AA=休眠）。本协议由 vxe-win rog 模块按配对表识别型号并选通道；只读，不写设置。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CEA",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E5D",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1DA0",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C31",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1DF1",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E3D",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E3E",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E05",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E41",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E42",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D6A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 12 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 14,
      "status": {
        "offset": 0,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "ASUS ROG 华硕 Omni 接收器 键盘 配对表 Azoth 夜魔 Falchion 魔导士 Scope Morph 术士"
  },
  "asus-rog-omni-mouse": {
    "schema_version": 1,
    "label": "华硕 ROG Omni 接收器 鼠标通道（配对表识别）",
    "vendor": "华硕 ROG",
    "notes": "来源 HaloBattery AsusProvider.Omni.cs/Protocol.cs、ferloom rog_omni.rs、krisgfx9 rog.cpp：0B05:1ACE Omni 接收器 MI_02 col01 FF02:0001 report 1 配对表（01 A0 00 00，byte5 起每 4 字节小端 PID，0 结束）；col03 FF01:0001 report 3 发 03 12 07 读鼠标电量（offset 5，charging offset 10 != 0，FF AA=休眠，电量 0 且未充电视为休眠）。型号含 Harpe Ace / Keris II / Gladius III 等；本协议由 vxe-win rog 模块按配对表识别型号并选通道，同时兼容这些型号直连的 00 12 07。只读，不写设置。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A72",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A70",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B0A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A94",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A92",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A68",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A6A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A66",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B1A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B18",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B16",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C0E",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D4E",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D4C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B65",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B63",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B68",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B69",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B67",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AD7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "03 12 07",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 11,
      "status": {
        "offset": 0,
        "ok_values": [
          3
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "ASUS ROG 华硕 Omni 接收器 鼠标 配对表 Harpe 龙鳞 Keris 刃 Gladius 战刃 Strix Impact"
  },
  "dareu-a950-air": {
    "schema_version": 1,
    "label": "达尔优 DAREU A950 AIR V2 鼠标",
    "keywords": "DAREU 达尔优 A950 AIR V2",
    "vendor": "达尔优 DAREU",
    "notes": "来源 Voltide（DAREU Driver 1.5.7 逆向 + 实机）：17 字节 08 04 + 14x00 + 49（校验和 sum<55?85-sum，0x49 即此查询的值，CompX 同族帧）；回包 08 04 00 00 00 02 PP CS…，status offset5=2，电量 offset 6，offset 7 = 1 充电 / 2 满。 vigil-watt 补 260D:1117 A950 PRO Mg（Xueluoa1 标注专用电量未接入，需真机核对）。",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1175",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1154",
        "wired_pid": "1196"
      },
      {
        "vid": "260D",
        "pid": "1114",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1117",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 5,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "x7-crociris": {
    "schema_version": 1,
    "label": "CROCIRIS X7 / XIBERIA DS / M7 鼠标",
    "vendor": "CROCIRIS",
    "notes": "来源 Voltide（Crociris Hub KM WebHID 逆向）、BrimDeck Xiberia.cs（ds-mouse-hid / Voltide X7MouseProvider）与 Octans：65 字节 00 AA 12 00 00（命令 0x12 查电量）；回包 00 55 12 <len> <result> <charging> <percent> …，status offset1=0x55，offset 5 = 充电（非 0），电量 offset 6。BrimDeck 对 36F9:AA20/AA22（X7 Receiver 8K / DS 接收器）及 3554:1111/1112（XIBERIA M7 线材/接收器，FF0A:0001）同帧；休眠/满电判定以 BrimDeck 为准，本声明式字段仅覆盖常规回包。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "AA20",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "AA22",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "1111",
        "wired_pid": "1112"
      }
    ],
    "match": {
      "usage_page": "0xFF0A",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 12 00 00",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 1,
        "ok_values": [
          85
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "X7 Receiver 8K CROCIRIS XIBERIA DS 接收器 M7 鼠标 36F9 AA20 AA22 3554 1111 1112"
  },
  "xiberia-t7": {
    "schema_version": 1,
    "label": "西伯利亚 XIBERIA T7 / K03S / K06S / T10 / S21GS 耳机",
    "keywords": "XIBERIA 西伯利亚 T7 K03S K06S T10 S21GS 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "notes": "来源 myfinder xiberia 家族（BrimDeck Xiberia.cs / Voltide XiberiaT7Provider.cs，#2259/#3396/#56/#259/#3266/#846/#852/#225/#271）：36F9:F008(T7)/F016(K03S)/F002(K06S)/F001(T10)，FF90:0001/FF82:0001，64B；主查询从索引 0（恒 100）改为 55 65 01；回包 55 65 LL SS：02 放电、03/00 充电、04 满电 100 充电、1A 休眠；产品串 F016 需 XIBERIA K03S、F002 需 XIBERIA K06S Wireless、F001 需 XIBERIA T10 Wireless。VXE 侧未实机验证。 myfinder 2.3.0 补 Actions 2.4G：36F9:F039 S21GS、C009 K03S、F009 CROCIRIS T7 GT、F027 K03S V2 PRO、10D6:4801 K03S（均按精确产品串门控，其他产品串不发送）。Actions 型号（36F9:F039/C009/F009/F027、10D6:4801）改用 XIBERIA ActHID GetDevStatus 的只读状态查询 55 10 01（report 0x55/64B；回包 55 10 01…：byte[4] 1=2.4G 已连接/2=有线/0=未连接，byte[7]&0x7F 电量；冷接收器 byte[4]=0 时先发 55 AA 55 AA 55 前导等待 2.5s 重试），并保留旧 55 65 01 回退；来源开源 K03 ActHID 客户端 LoadLib.cpp 与 myfinder xiberia_actions_4801。",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F008",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F016",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F002",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F001",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F039",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "C009",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F009",
        "wired_pid": ""
      },
      {
        "vid": "36F9",
        "pid": "F027",
        "wired_pid": ""
      },
      {
        "vid": "10D6",
        "pid": "4801",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 64,
      "markers": [[0, 85], [1, 101]],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging_any": [0, 3, 4]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 8,
      "pick": "mode_nonzero"
    }
  },
  "atk-n9v2-ultimate": {
    "schema_version": 1,
    "label": "艾泰克 ATK N9V2 ULTIMATE 耳机",
    "keywords": "N9 V2 ULTRA ULTIMATE 海王星 耳机 ATK N9V2",
    "vendor": "艾泰克 ATK",
    "notes": "来源 Voltide（ATK HUB app.asar bolutek 协议逆向）、BrimDeck AtkHeadsets.cs 与 wushuai myfinder atk_headset.py：FF90:0001 口 64 字节 55 65 01（命令 0x65，目标 0x01 耳机）；回包 55 65 PP SS…，电量 offset 2，offset 3 = 2 放电 / 3 充电 / 4 满 / 1A 离线；必须走 FF90（FF82 拒收），写入用 WriteFile 非 SetOutputReport。373B:1262 接收器 / 1261 线材为 N9 V2 Ultimate，12D4 / 12D3 为 N9 V2 PRO，12D6 / 12D5 为 N9 V2 ULTRA，线材与接收器同帧；同族 10D6:B011 / 10D6:0016。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1262",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1261",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12D6",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12D5",
        "wired_pid": ""
      },
      {
        "vid": "10D6",
        "pid": "B011",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12D4",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12D3",
        "wired_pid": ""
      },
      {
        "vid": "10D6",
        "pid": "0016",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 1,
        "ok_values": [
          101
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "mchose-v9-headset": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G9/S9/V9 耳机",
    "keywords": "V9 PRO X9 迈从 MCHOSE Turbo",
    "vendor": "迈从 MCHOSE",
    "notes": "来源 Voltide（myfinder-device-battery#61 实机抓包）与 wushuai0802 mchose_headset：FF90:0001 口双向 64 字节 55 65 01；回包 55 65 PP SS…，电量 offset 2，状态 offset 3=02 放电 / 00/03 外接电冻结 / 04 满电（仅 V9 PRO 且 100）/ 1A 关机；291D:385D 上 S9 PRO/G9/V9 等 BLK P1 型号不支持，按产品名门控。伴生 3837:6008 灯效口不用管。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "600A",
        "wired_pid": ""
      },
      {
        "vid": "291D",
        "pid": "385D",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "600D",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "6045",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "6009",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "0001",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "033B",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "0331",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "0347",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "0379",
        "wired_pid": ""
      },
      {
        "vid": "2B0D",
        "pid": "0168",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "2725",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A13",
        "wired_pid": ""
      },
      {
        "vid": "10D6",
        "pid": "0019",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "0020",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "0002",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "0343",
        "wired_pid": ""
      },
      {
        "vid": "0D8C",
        "pid": "05C7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": 64,
      "report_id": null
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 1,
        "ok_values": [
          101
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-mouse": {
    "schema_version": 1,
    "label": "华硕 ROG Keris AimPoint 等直连鼠标",
    "vendor": "华硕 ROG",
    "notes": "来源 control-center（libratbag asus.c 补 0x0712 电量命令，Keris Wireless AimPoint）：FF01 私有协议口 65 字节 00 12 07（report id 0 + GET_BATTERY 0x0712 小端）；回包 00 12 07 00 00 PP …，电量 offset 5；另补 HaloBattery AsusProvider Known（G-Helper / BatteryTray）中的 Gladius III Wireless 197D/197F、Chakram X 1A18/1A1A、Spatha X 1977/1979、TUF M4 19F4、TX 1A8D、TX Mini 1AF3/1AF5、TX Mini Miku 1C5A、TUF Mini Miku 1C56/1C57、MD200 1A24（接口 2）、ProArt MD301 1CD3/1CD5（接口 3）。充电字节在部分固件恒为 1，本协议不出充电态；老款 0..4 档鼠标走 asus-rog-mouse-quarter，AA 电池的 Strix Carry 走 asus-rog-strix-carry。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A66",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A68",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1949",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D4C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B63",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B67",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B16",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A24",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CD3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CD5",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "197F",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "197D",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A1A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A18",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1979",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1977",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "19F4",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A8D",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AF5",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AF3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C5A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C57",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C56",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 12 07",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 1,
        "ok_values": [
          18
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "ASUS ROG 华硕 鼠标 Keris AimPoint Gladius Chakram Spatha TUF TX MD200 ProArt MD301"
  },
  "hyperx-cloud2-wireless": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud II Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "notes": "来源 myfinder-device-battery（HeadsetControl hyperx_cloud_2_wireless 同源）与 battery-hub 2.1.4（table.js）：FF90/0303 口 52 字节 06 FF BB 02（cmd 02=电量）；回包 06 FF BB 02…，电量 offset 7；回包 [5..7] 全零视为无读数（read_matching 跳过零帧）；充电需另发 cmd 03（单查询 schema 不含）。0x0696 旧款 / 0x018B 新款（HP 时期），0x0C8C Cloud Flight PS、0x0D93 Stinger 2 共用本协议。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0696",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "018B",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0C8C",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0D93",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0303",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 FF BB 02",
      "out_len": null,
      "in_len": null,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          255
        ],
        [
          2,
          187
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 7,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "HyperX Cloud II Wireless"
  },
  "hyperx-cloud3-wireless": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud III / II Core Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "notes": "来源 myfinder-device-battery（HyperHeadset cloud_iii_wireless，NGENUITY USBPcap 对照）与 battery-hub 2.1.4（table.js）：FF13/0001 口 62 字节 66 89（cmd 089=电量）；回包 66 89 或 66 0D，电量 [4]；[2..4] 全零为零帧/休眠；充电另发 66 8A（回包 66 8A 或 66 0C，[2] 1=充电 2=满/非充）。05B7/0C9D/0FCC=Cloud III，0995/0795=Cloud II Core；03F0:069F 仅出现在 HyperHeadset 列表（上游未实机确认）。部分接收器只收 Feature 报文（write 报错 1 时读不到）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "05B7",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0C9D",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0FCC",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0995",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0795",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "069F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "66 89",
      "out_len": null,
      "in_len": null,
      "report_id": null,
      "steps": [
        {
          "action": "write",
          "payload_hex": "66 89",
          "wait_ms": 30
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              102
            ]
          ],
          "wait_ms": 0
        },
        {
          "action": "write",
          "payload_hex": "66 8A",
          "optional": true
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              102
            ]
          ],
          "optional": true,
          "wait_ms": 0
        }
      ]
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          137,
          13
        ]
      },
      "level": {
        "offset": 4,
        "frame": 0
      },
      "charging": {
        "offset": 2,
        "frame": 1,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "HyperX Cloud III Core Wireless"
  },
  "hyperx-alpha2": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Alpha 2 耳机",
    "vendor": "极度未知 HyperX",
    "notes": "来源 myfinder-device-battery（NGENUITY USBPcap #26 双电量对照）：FF13/FF00 口 64 字节 50 02；回包 51 02…，电量 offset 2。充电=offset 6 bit7（位域，schema 无掩码故暂不出充电态）。勿用 61 02 帧（非电量）。03F0:08BE 控制半体（0ABE 是纯音频）。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "08BE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0xFF00",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "50 02",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 3,
      "status": {
        "offset": 0,
        "ok_values": [
          81
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "HyperX Cloud Alpha 2"
  },
  "compx-ff02-17b": {
    "schema_version": 1,
    "label": "艾泰克 ATK / 威界 VXE 自动识别鼠标",
    "vendor": "艾泰克 ATK / 威界 VXE",
    "keywords": "ATK VXE 其他 未列型号 其他鼠标 自动识别",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "104D",
        "wired_pid": "103F"
      },
      {
        "vid": "373B",
        "pid": "1040",
        "wired_pid": "104C"
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vxe-r1-family": {
    "schema_version": 1,
    "label": "威界 VXE R1 Pro Max / R1 SE 鼠标",
    "vendor": "威界 VXE",
    "keywords": "VXE R1 Pro Max R1 SE R1 SE+ 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F58A",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F58C",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F58E",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F58F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "atk-f1-family": {
    "schema_version": 1,
    "label": "艾泰克 ATK F1 / A9 / X1 系列鼠标",
    "vendor": "艾泰克 ATK",
    "keywords": "ATK 艾泰克 F1 A9 X1 X1 V2 A9 Ultimate F1 V2 烈空 海王星 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。2026-12-29 修正 373B:11D9 型号归属：从 F1 Pro Max / F1 V3 / F1 Ultimate 移除，改由 A9 Ultimate（11B6 有线）/ F1 V2 / X1 V2 共用；无唯一身份时由用户手选型号，不再默认第一项（来源 atk-battery 技术方案、ferloom 汇总与用户实机确认）。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "101B",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "101A",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1015",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1303",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12A9",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11D9",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11E4",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1085",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1031",
        "wired_pid": "102E"
      },
      {
        "vid": "373B",
        "pid": "11B6",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1196",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "pulsar-x2": {
    "schema_version": 1,
    "label": "派世 Pulsar X2 / Link 8K 鼠标",
    "vendor": "派世 Pulsar",
    "keywords": "Pulsar 派世 X2 V2 Mini CrazyLight Link 8K 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F508",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F507",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "5406",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "3414",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "5501",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "scyrox-8k": {
    "schema_version": 1,
    "label": "赛洛斯 Scyrox 8K 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "keywords": "Scyrox 8K 接收器 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F517",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5F7",
        "wired_pid": "F5F6"
      },
      {
        "vid": "3554",
        "pid": "F5F4",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "hitscan-hyperlight": {
    "schema_version": 1,
    "label": "Hitscan Hyperlight 鼠标",
    "vendor": "Hitscan",
    "keywords": "Hitscan Hyperlight 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3770",
        "pid": "0200",
        "wired_pid": ""
      },
      {
        "vid": "3770",
        "pid": "0100",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-f1-pro": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 F1 Pro 4K 鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 F1 Pro Dragonfly 鼠标 4K",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F505",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F506",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F502",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB50",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-f2-compx": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 F2 大师+ 鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 F2 大师 Dragonfly 鼠标",
    "notes": "CompX 17 字节 08 04…49（校验 0x55-sum）；回包电量 offset 6、offset 7 非零=充电、8..9 毫伏。373B 表外型号自动命中（精确 PID 条目优先）。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB56",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB57",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB3D",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB3E",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB49",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-v98-kb": {
    "schema_version": 1,
    "label": "VGN V98 Pro 键盘",
    "vendor": "VGN",
    "keywords": "VGN V98 Pro 键盘",
    "notes": "FF1C/0092 口 64 字节 04 00 00 1A 06；回包 [3]=0x1A、[8]=电量、[9]=0/1 充电。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 00 00 1A 06",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 3,
        "ok_values": [
          26
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "hecate-g3m": {
    "schema_version": 1,
    "label": "漫步者 HECATE G3M Pro 鼠标",
    "vendor": "漫步者 HECATE",
    "keywords": "HECATE 漫步者 G3M Pro 鼠标",
    "notes": "FF1C/0092 口 64 字节 04 00 00 1A 06；回包 [3]=0x1A、[8]=电量、[9]=0/1 充电。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "706E",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "706B",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "000C",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "000F",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "0024",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 00 00 1A 06",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 3,
        "ok_values": [
          26
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "cherry-mx2-pro": {
    "schema_version": 1,
    "label": "樱桃 CHERRY MX 2.0S WL Pro 键盘",
    "vendor": "樱桃 CHERRY",
    "notes": "来源 myfinder-device-battery（#482 用户对照，差 3-4 个百分点）：FF1C/0092 口 64 字节 04 20 00 1A 06 + 59 零；回包 byte8=电量 1-100、byte9=0/1 充电。046A:01E0=Dongle、046A:01DE=键盘本体（MI_01）。BLE 0687:01DE 走系统蓝牙电量。",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01E0",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01DE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 20 00 1A 06",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 3,
        "ok_values": [
          26
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "CHERRY MX 2.0S WL Pro"
  },
  "lingbao-m1pro": {
    "schema_version": 1,
    "label": "凌豹 M1 Pro 鼠标",
    "vendor": "凌豹 Lingbao",
    "notes": "来源 myfinder-device-battery（#171 两条 65% 帧）：FF00/0001 口 Feature 报告 0x0F（33 字节），单次 GetFeature；byte18=电量 1-100、byte19=0。088D:052F（产品名 Wireless-Receiver，MI_01）。",
    "known_ids": [
      {
        "vid": "088D",
        "pid": "052F",
        "wired_pid": ""
      },
      {
        "vid": "088D",
        "pid": "052E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "0F",
      "out_len": null,
      "in_len": 33,
      "report_id": 15
    },
    "response": {
      "min_length": 19,
      "status": {
        "offset": 19,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "凌豹 M1 Pro"
  },
  "moondrop-gm01": {
    "schema_version": 1,
    "label": "水月雨 MOONDROP GM01 Pro 耳机",
    "vendor": "水月雨 MOONDROP",
    "notes": "来源 myfinder-device-battery（#127 用户实机 50%）：FF02/0002 口报告 0x4B，发 4B 80 27 00 + 补零；回包索引 8 非零、索引 9=电量 0-100。35D8:0133。",
    "known_ids": [
      {
        "vid": "35D8",
        "pid": "0133",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4B 80 27 00",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 0,
        "ok_values": [
          75
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "水月雨 GM01 Pro"
  },
  "mchose-a7-v3": {
    "schema_version": 1,
    "label": "迈从 MCHOSE A5 / A7 / K7 系列鼠标",
    "keywords": "K7 V2 A7 V3 A5 V3 迈从 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "notes": "来源 myfinder-device-battery（OpenMouse V3 codec，#535 实机 84%）、battery-hub table.js:2426（productIds 1014…4041，f[8]==0xFF 未就绪跳过、f[20] 1..100、f[19]==1 充电）与 vigil-watt mchose.md §3.1–3.3（真机样本 4D 01 01 10 00 09 00 00 37 38 26 40 04 00 00 00 00 10 02 00 64 00 08 E4 EF）：FF01:0001 口 64 字节 4D 01 01 00 00 09 00 00 08（cmd 0x0900 只读电源查询，XOR 校验）；回包长度≥21、[0]=4D、[4]=0、[5]=9，[8]=配对 VID 低字节（0xFF 未就绪跳过），[19]=充电（0 正常 / 1 充电 / 2 满电，非零按充电），[20]=电量 1..100（0 视为尚未算出，拒绝回显）。通用 dongle 1014/1018 多型号共用；覆盖 A5 V3（本体 4035/4042/4026/4034）、A7 V3、K7 V2（本体 403B/4027/403C/4028）等。3837:4042 与 mchose-gmouse（G3 V2 Pro，FF01:0010）共用 PID，按界面 usage/型号分流。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1018",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "1014",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "100C",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "1001",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "101D",
        "wired_pid": ""
      },
      {
        "vid": "0BDA",
        "pid": "4762",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4028",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4031",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4035",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4042",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4026",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4034",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "403B",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4027",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "403C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4D 01 01 00 00 09 00 00 08",
      "out_len": 64,
      "in_len": 64,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          77
        ],
        [
          4,
          0
        ],
        [
          5,
          9
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "hyperx-cloud-alpha-wireless": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Alpha Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "notes": "03F0:098D，FF43/0202口，21 BB 0B查询。3.2.0依据HeadsetControl d8865353 src/devices/hyperx_calphaw.c与HyperBatteryMonitor 999d40bc Devices/CloudAlphaWirelessDevice.cs交叉纠正：电量为回包offset3，不是0x0B命令值对应的offset11。充电必须独立21 BB 0C查询，本单步profile不推断充电；尚无本地硬件验收。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "098D",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "1743",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "1765",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF43",
      "usage": "0x0202",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "21 BB 0B",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 2,
        "ok_values": [
          11
        ]
      },
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "HyperX Cloud Alpha Wireless"
  },
  "hecate-g5m": {
    "schema_version": 1,
    "label": "漫步者 HECATE G5M Pro 鼠标",
    "keywords": "漫步者 HECATE G5M Pro",
    "vendor": "漫步者 HECATE",
    "notes": "来源 vigil-watt（HECATE Connect 二进制命令表 + 真机 5/5）：FF1C/0092 口 64 字节 04 00 00 1A + 零（0x1A=状态/电量命令）；回包 04 00 00 1A 00 00 00 00 LL CC…，[3]=0x1A 帧标志、[8]=电量、[9]=0 放电/1 充电/2 满。35BB:D00B。",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D00B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 00 00 1A",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 3,
        "ok_values": [
          26
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "ganss-gs3104": {
    "schema_version": 1,
    "label": "高斯 GANSS GS3104T-Pro 键盘",
    "vendor": "高斯 GANSS",
    "keywords": "高斯 GANSS GS3104T Pro 键盘 GS3104T-Pro",
    "notes": "来源 HaloBattery（gs3104t.json / #784，ferloom #968 实机）：05AC:024F、FF60:0061，产品串含 GS3104T（忽略大小写/trim）才认领；查询 33 字节 00 AA 10 18 + 29x00，回包 55 10 18…，电量 [25] 1..100、充电 [26] 1/2。同 PID 另有 GS3075T/AULA F108/MCHOSE 等。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 18 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [0, 85],
        [1, 16],
        [2, 24]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 26,
        "when_charging_any": [1, 2]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "aula-f108": {
    "schema_version": 1,
    "label": "狼蛛 AULA F108 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "狼蛛 AULA F108 Pro 键盘",
    "notes": "05AC:024F 同指纹（高斯/狼蛛同硅方案），33 字节 00 20 01…21 查询；回包电量 offset 4。品牌按产品名区分，协议相同。3554:F5D5 为清单 V3 SE 补表条目，VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 20 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 21",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          32
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "darkrim-shadow": {
    "schema_version": 1,
    "label": "寸渊影弑 DARKRIM SHADOW 耳机",
    "keywords": "影弑 DARKRIM 耳机 寸渊影弑 SHADOW",
    "vendor": "寸渊影弑 DARKRIM",
    "notes": "来源 vigil-watt（真机逐字节 + CRC-16/CCITT 校准）：FF02/0002 口 65 字节 00 FE 00 10 00 02 00 00 03 00 09 01 00 E2 3C（GetBasicInfo TLV09，CRC16 大端；写入须写满 65 字节）；回包 FE 00 11…01 01 LL，子类型=1（电量），载荷字节 bit7=充电、低 7 位=百分比。3654:6901（杰理方案，MI_03 口应答）。",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "6901",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 FE 00 10 00 02 00 00 03 00 09 01 00 E2 3C",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 15,
      "status": {
        "offset": 10,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 12,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 12,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-f1-kc2": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 F1 V5 Turbo+ 鼠标",
    "vendor": "VGN",
    "notes": "来源 vigil-watt（VGN 网页驱动 kc2 控制器 + 真机）：FFC1/0001 口 64 字节 B3 06 + 零（report 0xB3，0xB5 备用）；回包 B4 06…，配置帧载荷[19]（Windows raw[20]）bit0-6=电量、bit7=充电。391D:1A23（2.4G）/391D:1026（有线，充电时换 PID 两码都认）。 myfinder 2.3.0 补有线 391D:1023/1024/1025/103C/103D/1042/1043/1045（skn_ultralink_8k 同帧）。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A23",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1026",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A20",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A21",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A22",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A35",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A36",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A3B",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A3C",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A3E",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1023",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1024",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1025",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "103C",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "103D",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1042",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1043",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1045",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC1",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 21,
      "status": {
        "offset": 1,
        "ok_values": [
          6
        ]
      },
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "VGN 蜻蜓 F1 V5 Turbo"
  },
  "lingbao-m5pro": {
    "schema_version": 1,
    "label": "凌豹 LEOBOG M5PRO Max 鼠标",
    "keywords": "LINGBAO M5PRO 凌豹 Max",
    "vendor": "凌豹 Lingbao",
    "notes": "来源 vigil-watt（Frida 注入官方驱动抓包修正：命令是 F7 非 0x83）与 battery-hub 2.1.4 gearhub.js（REQUEST 第 8 字节 0x08 = 0xFF−0xF7，新固件校验，旧固件忽略；3151:5006 等需要）：FFFF/0002 口 Feature 65 字节 00 F7 00 … frame[8]=0x08（SetFeature→GetFeature）；回包 [2]=0 成功、[3]=电量、[5]=1 充电。3151:402D（MI_02；有线 4026 只回显不认）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "402D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 6,
      "status": {
        "offset": 4,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "eweadn-s9pro": {
    "schema_version": 1,
    "label": "前行者 EWEADN S7 / S9 无线鼠标",
    "vendor": "前行者 EWEADN",
    "notes": "来源 myfinder-device-battery + vigil-watt（E-HUB 逆向）：FF00/0001 口 feature 64 字节 03 20 50 00 00 4F 81 + 零（SetFeature 后约 100ms GetFeature 03）；回包 03 50 00 0B…LL…A5 5A，字节 6 bit7=充电、低 7 位=电量。372E:1026。",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "1026",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1027",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1029",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "103D",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "105E",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "106E",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "107B",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "107C",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "108A",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "108D",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1019",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "102A",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "101F",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1033",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1055",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "101C",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "103F",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "10C5",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A302",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A305",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A307",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A308",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A312",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A313",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A315",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A316",
        "wired_pid": ""
      },
      {
        "vid": "331A",
        "pid": "503F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "03 20 50 00 00 4F 81",
      "out_len": null,
      "in_len": 64,
      "report_id": 3
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 1,
        "ok_values": [
          80
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 6,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    },
    "keywords": "前行者 EWEADN S9 PRO 8K"
  },
  "vgn-ryms": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 / F1 / F2 / Y2 系列鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 Dragonfly ryMs Y2 F1 F2 3 Pro Max Ultra 接收器 鼠标 2.4G V2 V5",
    "notes": "来源 myfinder-device-battery 1.3.11-beta.12（VGN HUB ryMs 驱动）：391D:1A04/1A08/1A13/1A25/1A2B/1A41，FFFF/0002 口无编号 Feature 65 字节；发 00 F7 + 6x00 + 校验 08，回包 [3]=电量、[5]=1 休眠；充电未知。1A04 贡献者实测 92%/91%。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A04",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A08",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A13",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A25",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A2B",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A41",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1005",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 08",
      "out_len": null,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 6,
      "status": {
        "offset": 1,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-f1-moba-f503": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 F1 系列鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 F1 Moba F503 Dragonfly 鼠标",
    "notes": "来源 myfinder-device-battery（#592 用户完整回复 95%）+ CompX 同族帧：3554:F503 / FF02:0002，17 字节 08 04 + 14x00 + 49；回包电量 offset 6、offset 7 非零=充电。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F503",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "delux-gh8k": {
    "schema_version": 1,
    "label": "多彩 DELUX GH8K / M900 Ultra 2.4G 鼠标",
    "vendor": "多彩 DELUX",
    "keywords": "DELUX 多彩 GH8K M900 Ultra 鼠标 接收器 2.4G",
    "notes": "来源 myfinder-device-battery 1.3.11-beta.12（贡献者 GH8K 90%、用户复验 85%）：3554:FB26 / FF02:0002，双向单一报告 08、17 字节；发 08 04 + 14x00 + 49，回包 status[2]=0、电量[6]；充电位未证实，不显示充电态。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB26",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 17,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "atk-v75x": {
    "schema_version": 1,
    "label": "艾泰克 ATK V75X / 黑爵 AJAZZ AK966 键盘",
    "vendor": "艾泰克 ATK / 黑爵 AJAZZ",
    "keywords": "ATK V75X AJAZZ AK966 Evision 键盘 有线 USB",
    "notes": "来源 HaloBattery 1.17.0（ATK HUB Evision 驱动）与 ferloom #451（AK966 接收器 70/80%、线 93% 充电）：320F:5055 有线 / 5088 接收器，FF1C:0092 64B；请求 04 01 00 1A 00 + 零；回包长度≥10、[0]=04 [1]=01 [2]=00、[3]=1A（0xFF 休眠/线连拒绝）、[5]=[6]=0、[8] 1..100、[9] 0/1/2；拒绝回显。5088/5055 与 VGN/Rainy75 共用，5088 仅产品串含 AJAZZ AK966 才认领。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5055",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 01 00 1A 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [0, 4],
        [1, 1],
        [2, 0],
        [3, 26],
        [5, 0],
        [6, 0]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging_any": [1, 2]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "beitong-kp40d": {
    "schema_version": 1,
    "label": "北通 KP40D 手柄",
    "vendor": "北通 BETOP",
    "keywords": "北通 BETOP KP40D 手柄 接收器 2.4G",
    "notes": "来源 HaloBattery 1.17.0（iControl USBPcap）：20BC:515C，00FF/0003 厂商集合；64 字节 02 15 + 62x00；回包 02 15 开头，电量[2]，[4]=0x51 充电 / 0x50 放电（手柄估算值）。",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "515C",
        "wired_pid": "515B"
      },
      {
        "vid": "20BC",
        "pid": "5159",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5170",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5166",
        "wired_pid": "5165"
      },
      {
        "vid": "20BC",
        "pid": "5164",
        "wired_pid": "5163"
      },
      {
        "vid": "20BC",
        "pid": "514A",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5151",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5153",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5134",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5130",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "516E",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5160",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5174",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "518B",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "518D",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5127",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5128",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x00FF",
      "usage": "0x0003",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 15",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 0,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "when_charging": 81
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-speednova": {
    "schema_version": 1,
    "label": "华硕 ROG Harpe II Ace / Extreme 鼠标",
    "vendor": "华硕 ROG",
    "keywords": "ASUS ROG 华硕 SPEEDNOVA 8K Harpe II Ace Extreme 龙鳞 2 鼠标 1AD0 1C69",
    "notes": "来源 G-Helper / HaloBattery AsusProvider.cs HarpeIIAce（PR #364）/ myfinder：接收器 0B05:1AD0 在 FF01:0001（mi_02&col03）报告 03、64 字节；发 03 12 07 + 61x00，回包 03 12 07 开头，电量[5]、[10]>0 充电；如有 EXTREME 产品名则为 Harpe II Extreme，否则 Harpe II Ace。有线电缆 0B05:1C69 在 FF01 接口 0 用无编号 00 12 07，由 vxe-win rog 模块读取；1AD0 同时可能是配对键盘 Azoth 96 HE（配对表 1C12）的接收器。只读。VXE 侧未实机验证。 myfinder #4032/#4099 补 0B05:1E32 ROG Harpe II Ace Mini（MI_03 FF01:0001 64B 03 12 07，level[5]/charging[10]）。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AD0",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C69",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1E32",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "03 12 07",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 11,
      "status": {
        "offset": 0,
        "ok_values": [
          3
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "mchose-g7": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G7 鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 G7 YJX 鼠标 YJX-CHIP",
    "notes": "来源 myfinder-device-battery（@kek353 实机 46%）：A8A5:2255 / FF01:0010；65 字节 00 55 30 A5 0B 2E 01 01 01 + 零；回包 AA 30 开头，电量[8]、[9] 非零=充电。实包来源：用户日志 2026-12-25 迈从 G7 65B 回包 00 AA 30 A5 0B 0A 01 01 01 2E 00 ...（report ID 前缀 0x00 导致标记/电量/充电位在偏移 1/2/9/10），VXE 侧实机日志验证。精确 PID 优先于 TAIDU 的 A8A5 通配，避免把 G7 认成钛度。",
    "known_ids": [
      {
        "vid": "A8A5",
        "pid": "2255",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4012",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4013",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0010",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 30 A5 0B 2E 01 01 01",
      "out_len": 65,
      "in_len": 65,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          1,
          170
        ],
        [
          2,
          48
        ]
      ],
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  }
}
"#;

/// A/B 扩充批次：新增 profile 独立存放，避免改动 57 条内置 JSON 的原有块。
const COMMUNITY_JSON: &str = r#"
{
  "mchose-kb-ff04": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G98 V2 / G98 Pro 键盘",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 41E4 键盘接收器 FF04",
    "notes": "myfinder 与 wushuai0802：41E4:2001 同一物理接收器在唯一 FF04:0002 或 FF02:0002 上取单一 ID 13、双向 20 字节；13 4A 01..5E，电量[5]、[6]=16 充电。",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "2001",
        "wired_pid": ""
      },
      {
        "vid": "41E4",
        "pid": "2004",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF04",
      "usage": "0x0002",
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": 20,
      "in_len": 20
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [0, 19],
        [1, 74],
        [2, 1],
        [3, 0],
        [4, 2]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    }
  },
  "zaopin-z2-mini": {
    "schema_version": 1,
    "label": "Zaopin Z2 Mini 鼠标",
    "vendor": "Zaopin",
    "keywords": "Zaopin Z2 Mini 鼠标",
    "notes": "Fan4Metal：Compx 17B，3554:F524/F526。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F524",
        "wired_pid": "F526"
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": 17,
      "in_len": 17
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 7,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 6
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "steelseries-arctis-7plus": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis 7+ 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis 7+ 耳机",
    "notes": "battery-hub：FFC0:0001 / interface 3 / 00 B0；f[1]=1 离线、f[2] 0..4 档、f[3] 充电。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "220E",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2212",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2216",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2236",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 B0",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 1,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 2,
        "min": 0,
        "max": 4,
        "scale": 25
      },
      "charging": {
        "offset": 3,
        "nonzero": true
      }
    }
  },
  "steelseries-arctis-nova5": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova 5 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Nova 5 3P 耳机",
    "notes": "battery-hub：FFC0:0001 / interface 3 / 00 B0；f[1]=2 离线、f[3] 电量、f[4]=1 充电。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2232",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2253",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2269",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "226D",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2255",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2264",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 B0",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 3
      },
      "charging": {
        "offset": 4,
        "when_charging": 1
      }
    }
  },
  "steelseries-arctis-nova7": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova 7 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Nova 7 7X 7P 耳机",
    "notes": "battery-hub：FFC0:0001 / interface 3 / 00 B0；f[1]=0 在线、f[2] 电量（部分型号 0..4 档）、f[3] 充电。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2202",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2206",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "223A",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2258",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "227A",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "227E",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "229E",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22A1",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22A4",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22A5",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22A9",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22AD",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "220A",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22A7",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "2298",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "22AB",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 B0",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 1,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 2,
        "min": 0,
        "max": 4,
        "scale": 25
      },
      "charging": {
        "offset": 3,
        "nonzero": true
      }
    }
  },
  "steelseries-arctis1": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis 1 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis 1 耳机",
    "notes": "battery-hub 2.1.4：FF43:0202 / interface 3 / 06 12 并回显 06 12；f[2]=1 离线、f[3] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12B3",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "12B6",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "12D5",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "12D7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF43",
      "usage": "0x0202",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 12",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 4,
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 3
      },
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          18
        ]
      ]
    }
  },
  "steelseries-arctis7": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis 7 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis 7 耳机",
    "notes": "battery-hub 2.1.4：FF43:0202 / interface 5 / 06 18 并回显 06 18；f[2] 电量（0 离线）。1038:12AD（2018 款）拆至 steelseries-arctis7-2018（先 06 14 查链路）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1252",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1260",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1280",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF43",
      "usage": "0x0202",
      "interface": 5,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 18",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          24
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "steelseries-nova-pro": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova Pro Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Nova Pro Wireless 耳机",
    "notes": "battery-hub：接口 4 / 06 B0；f[6] 0..8 档、f[15] 充电。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12E0",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "12E5",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "225D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF43",
      "usage": "0x0202",
      "interface": 4,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 B0",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 16,
      "level": {
        "offset": 6,
        "min": 0,
        "max": 8,
        "scale": 12.5
      },
      "charging": {
        "offset": 15,
        "nonzero": true
      }
    }
  },
  "nzxt-lift-elite": {
    "schema_version": 1,
    "label": "恩杰 NZXT Lift Elite 无线鼠标",
    "vendor": "恩杰 NZXT",
    "keywords": "NZXT Lift Elite 鼠标 无线鼠标",
    "notes": "myfinder：FFCA:0001，4E 02 81 00 B0；level[17]、charging[22] bit0、ACK E5。",
    "known_ids": [
      {
        "vid": "1E71",
        "pid": "2101",
        "wired_pid": "2129"
      }
    ],
    "match": {
      "usage_page": "0xFFCA",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4E 02 81 00 B0",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 27,
      "status": {
        "offset": 0,
        "ok_values": [
          229
        ]
      },
      "level": {
        "offset": 17
      },
      "charging": {
        "offset": 22,
        "mask": 1,
        "nonzero": true
      }
    }
  },
  "wlmouse-beast": {
    "schema_version": 1,
    "label": "万灵竞记 WLmouse Beast X 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "keywords": "WLmouse Beast X Mini Pro Max 鼠标",
    "notes": "myfinder：FFFF:0000 Feature 65B，请求 00 00 00 02 02 00 83（含 report ID 0）；回包 00 A1/A2 00 02 02 00 83 <charging><level>，level[8]、charging[7]。",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A880",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A868",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          4,
          2
        ],
        [
          6,
          131
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          161,
          162
        ]
      },
      "level": {
        "offset": 8
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "zowie-ec-cw": {
    "schema_version": 1,
    "label": "卓威 ZOWIE EC-CW 鼠标",
    "vendor": "卓威 ZOWIE",
    "keywords": "ZOWIE EC1 EC2 EC3-CW 鼠标 EC-CW",
    "notes": "artnway：04A5:8006/8005，无编号 64B 00 A5 03；[0..1] mV LE、[2] %。",
    "known_ids": [
      {
        "vid": "04A5",
        "pid": "8006",
        "wired_pid": "8005"
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 A5 03",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 3,
      "level": {
        "offset": 2
      }
    }
  },
  "cooler-master-mm712": {
    "schema_version": 1,
    "label": "酷冷至尊 Cooler Master MM 系列鼠标",
    "vendor": "酷冷至尊 Cooler Master",
    "keywords": "Cooler Master MM712 MM731 鼠标",
    "notes": "artnway：interface 3 / FF0A / 00 46 81 00；[10] %、[11] 充电、[12] 链路。",
    "known_ids": [
      {
        "vid": "2516",
        "pid": "0169",
        "wired_pid": ""
      },
      {
        "vid": "2516",
        "pid": "01B7",
        "wired_pid": ""
      },
      {
        "vid": "2516",
        "pid": "0167",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF0A",
      "usage": null,
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 46 81 00",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          71
        ],
        [
          1,
          129
        ]
      ],
      "level": {
        "offset": 10
      },
      "charging": {
        "offset": 11,
        "nonzero": true
      }
    }
  },
  "lamzu-maya-x": {
    "schema_version": 1,
    "label": "兰族 LAMZU Maya X 鼠标",
    "vendor": "兰族 LAMZU",
    "keywords": "LAMZU Maya X Maya X V2 鼠标",
    "notes": "myfinder/artnway/fan4Metal：FFFF:0000 iface2 Feature 65B（含 report ID 0），请求 00 00 00 02 02 00 83；回包 [1]=0xA1、[4]=0x02、[6]=0x83、[7] 充电、[8] 电量（raw[0] 为 report ID 0）。",
    "known_ids": [
      {
        "vid": "373E",
        "pid": "001C",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "001D",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "001E",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "003A",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "003B",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0044",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "0016",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001F",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0007",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "000D",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "000E",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "0066",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "0067",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0048",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0005",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "000B",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "000C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001E",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0011",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0013",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0015",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "003C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "002C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0052",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0017",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0019",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001B",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0021",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0023",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0030",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0032",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0040",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0025",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0027",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0028",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "002A",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "002B",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "003E",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "003F",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0042",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0056",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0046",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0054",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0058",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "005A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0000",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          4,
          2
        ],
        [
          6,
          131
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          161
        ]
      },
      "level": {
        "offset": 8
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "razer-headset-64b": {
    "schema_version": 1,
    "label": "雷蛇 Razer BlackShark V2 Pro 2023 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 BlackShark V2 Pro 2023 0555 0556 0557 耳机",
    "notes": "quiet-battery（PolyForm，仅取协议事实）与 LargeAkon：1532:0555/0556/0557，64B 02 80 08…PA 信封；cmd 20 查连接、21 电量、2A 充电，均取 byte15。接收器在耳机关机时仍枚举，故先查连接（0=未确认）；充电失败只置未知、不丢弃电量。0565 已迁至 razer-blackshark-hyperspeed（MediaTek FF14 帧），0528/053A/0552 分别迁回 Avnera/Barracuda 协议。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0555",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0556",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0557",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A49",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "out_len": 64,
      "in_len": 64,
      "steps": [
        {
          "action": "write",
          "payload_hex": "02 80 08 00 00 50 41 08 00 03 20",
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              2
            ],
            [
              1,
              128
            ],
            [
              2,
              8
            ],
            [
              10,
              32
            ],
            [
              15,
              1
            ]
          ]
        },
        {
          "action": "write",
          "payload_hex": "02 80 08 00 00 50 41 08 00 03 21",
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              2
            ],
            [
              1,
              128
            ],
            [
              2,
              8
            ],
            [
              10,
              33
            ]
          ]
        },
        {
          "action": "write",
          "payload_hex": "02 80 08 00 00 50 41 08 00 03 2A",
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "wait_ms": 0,
          "expect": [
            [
              0,
              2
            ],
            [
              1,
              128
            ],
            [
              2,
              8
            ],
            [
              10,
              42
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 16,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          128
        ],
        [
          2,
          8
        ]
      ],
      "level": {
        "offset": 15,
        "frame": 1
      },
      "charging": {
        "offset": 15,
        "frame": 2,
        "nonzero": true
      }
    }
  },
  "raptoo-vt-passive": {
    "schema_version": 1,
    "label": "雷柏 VT 系列鼠标",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo 雷柏 VT 鼠标 系列鼠标",
    "notes": "hurttttr/myfinder：24AE / FF00:0002 被动 report 07，[8] 电量、[7] 状态（1=电池，2=充满/充电，3=充电；2/3 均判充电）。ferloom（GPL-3.0，仅取事实）补充二代 VT 接收器 1413/4613、1464/4664、1417 为同一 19B 帧；一代 7B 帧见 raptoo-7b-passive。Voltide v2.1.6 RapooProvider（24AE:1411 VT3S 实测）确认 byte7 状态 1=电池、2/3=充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1413",
        "wired_pid": "4613"
      },
      {
        "vid": "24AE",
        "pid": "1464",
        "wired_pid": "4664"
      },
      {
        "vid": "24AE",
        "pid": "1417",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "145B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1466",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0F",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B11",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B13",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "465B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4666",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1205",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1211",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1227",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1230",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1231",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1235",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1213",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1845",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "184B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1861",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1423",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4616",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1844",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1846",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1847",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1849",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1851",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1871",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1412",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1459",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B06",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A9",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1410",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4610",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A1",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A1",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1420",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4620",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "144A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "464A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1415",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4615",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1444",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4644",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "146A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "466A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1422",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4622",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B12",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B12",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4623",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1475",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4675",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B09",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B09",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1468",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4668",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A4",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A4",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B13",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1476",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4676",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B04",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B04",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "145D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "465D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4612",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0C",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0C",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4617",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "146D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "466D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B06",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A5",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A5",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1462",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4662",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1411",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4611",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A2",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A2",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0D",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1421",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4621",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "144B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "464B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "146E",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "466E",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B07",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B07",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A6",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A6",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B14",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B14",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1477",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4677",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B03",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B03",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1451",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4651",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1452",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4652",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0E",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0E",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1416",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1470",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4670",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B05",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B05",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A7",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A7",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1460",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4660",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0F",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1471",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4671",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B02",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B02",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A8",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46A8",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4659",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B15",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B15",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1478",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4678",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B0B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B0B",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "146C",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "466C",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1414",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4614",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B10",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B10",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1418",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4618",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1473",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4673",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B08",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B08",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14A9",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B11",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1474",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4674",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1B01",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4B01",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "14AA",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "46AA",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1453",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4653",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 19
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 9,
      "status": {
        "offset": 7,
        "ok_values": [
          0,
          1,
          2,
          3
        ]
      },
      "level": {
        "offset": 8
      },
      "charging": {
        "offset": 7,
        "when_charging_any": [
          2,
          3
        ]
      }
    }
  },
  "delux-inphic-passive": {
    "schema_version": 1,
    "label": "多彩 / 英菲克 / 攻击鲨 2.4G 鼠标",
    "vendor": "多彩 / 英菲克",
    "keywords": "DELUX Inphic Attack Shark 鼠标 2.4G",
    "notes": "来源 Fan4Metal mouse_tray PR #10（c197455）、artnway PollXenta（c5286d4）、battery-hub 2.1.4 beken.js（parseFrame）与 myfinder fa6x_passive.py：1D57:FA60/FA61/FA65/FA55/2155/212C/FA2A 被动 5B（000A:0000），03 <model> <40/41> <state> <level>；对齐 beken.js：仅接收器 PID 为 FA60/FA61 且 model∈{0x10,0x4D,0x85} 且 level<=10 时按十分位 ×10；FA65（8K）state==2 视为 100% 非充电；X3 Max（0x4E）state==2 视为充电且取 level；其余非 8K 型号 state==2 取 level 非充电，state==3 为充电（满电也保留充电），level<1 或 f[4]>100 拒绝；ARDOR GAMING Fury V2（model 0x00，state 0x13/0x33/0x73/0xF3/0x17/0x37/0x77/0xF7）按 state 高 4 位映射 25/50/75/100 非充电；首次连接可能先报假 100%，需连续两帧一致才采用，15 秒无新帧隐藏；覆盖有线 212C G3 Pro 与 FA61 推送。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA60",
        "wired_pid": "FA61"
      },
      {
        "vid": "1D57",
        "pid": "FA65",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "212C",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "FA2A",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "FA55",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "2155",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "2015",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "211B",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "2126",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x000A",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 5
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          3
        ]
      ],
      "any_markers": [
        [
          [
            2,
            64
          ]
        ],
        [
          [
            2,
            65
          ]
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          1,
          2,
          3
        ]
      },
      "charging": {
        "offset": 3,
        "when_charging_any": [
          3
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "glorious-model-wireless": {
    "schema_version": 1,
    "label": "奥丁 Glorious Model O/D 无线鼠标",
    "vendor": "奥丁（俗称）Glorious",
    "keywords": "Glorious Model O D Wireless 鼠标 无线鼠标",
    "notes": "artnway：258A Feature 65B，[3]=02 [4]=02 [6]=83；[1] 状态 A1、[6]=83、[7] 充电、[8] 电量。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2022",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2011",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2023",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2012",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2024",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2013",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2025",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2014",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2033",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2034",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2036",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "201A",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2027",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2018",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2031",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          6,
          131
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          161
        ]
      },
      "level": {
        "offset": 8
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  }
}
"#;

/// B 类第二批：G-Wolves / Ninjutso / Flydigi / Keychron / Rongyuan / Astro /
/// HyperX Pulsefire / Sony H5 / EWEADN S9 / Kysona / AULA L9 / AJAZZ /
/// Rapoo MT560 / MCHOSE L7 / AULA G9 / HyperX CF2 / Cetra。
const COMMUNITY2_JSON: &str = r#"{
  "g-wolves-new": {
    "schema_version": 1,
    "label": "游狼 G-Wolves 新协议无线鼠标",
    "vendor": "游狼 G-Wolves",
    "keywords": "G-Wolves HTM HSK HTX Fenrir 鼠标 无线鼠标 新协议",
    "notes": "myfinder：Feature 0/65B，请求 00 00 00 02 02 00 83（含 report ID 0）；回包 00 A1/A2 00 02 02 00 83 <charging><level>，状态在 [1]、level[8]、charging[7]。按 feature_len 65 选集合。",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3854",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "3808",
        "wired_pid": "3817"
      },
      {
        "vid": "33E4",
        "pid": "6808",
        "wired_pid": "6817"
      },
      {
        "vid": "33E4",
        "pid": "5608",
        "wired_pid": "5617"
      },
      {
        "vid": "33E4",
        "pid": "3608",
        "wired_pid": "3617"
      },
      {
        "vid": "33E4",
        "pid": "4719",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "feature_len": 65,
      "ignore_usage_page": true,
      "require_pid_hit": true
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "status": {
        "offset": 1,
        "ok_values": [
          161,
          162
        ]
      },
      "level": {
        "offset": 8
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "g-wolves-old": {
    "schema_version": 1,
    "label": "游狼 G-Wolves 旧协议无线鼠标",
    "vendor": "游狼 G-Wolves",
    "keywords": "G-Wolves HTS HTR HSK 鼠标 无线鼠标 旧协议",
    "notes": "myfinder：Feature 0/65B，请求 00 00 02 8F 01；回包含 report ID 0：00 A1 02 8F ..，状态 [1]=A1、level[6]、charging[5]。",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3908",
        "wired_pid": "3917"
      },
      {
        "vid": "33E4",
        "pid": "7904",
        "wired_pid": "7913"
      },
      {
        "vid": "33E4",
        "pid": "3708",
        "wired_pid": "3717"
      },
      {
        "vid": "33E4",
        "pid": "5308",
        "wired_pid": "5317"
      },
      {
        "vid": "33E4",
        "pid": "7704",
        "wired_pid": "7713"
      },
      {
        "vid": "33E4",
        "pid": "3508",
        "wired_pid": "3517"
      },
      {
        "vid": "33E4",
        "pid": "7908",
        "wired_pid": "7917"
      },
      {
        "vid": "33E4",
        "pid": "5808",
        "wired_pid": "5817"
      },
      {
        "vid": "33E4",
        "pid": "2708",
        "wired_pid": "2717"
      },
      {
        "vid": "33E4",
        "pid": "5408",
        "wired_pid": "5417"
      },
      {
        "vid": "33E4",
        "pid": "5708",
        "wired_pid": "5717"
      },
      {
        "vid": "33E4",
        "pid": "5908",
        "wired_pid": "5917"
      },
      {
        "vid": "33E4",
        "pid": "7204",
        "wired_pid": "7203"
      },
      {
        "vid": "33E4",
        "pid": "7708",
        "wired_pid": "7717"
      },
      {
        "vid": "33E4",
        "pid": "5804",
        "wired_pid": "5803"
      },
      {
        "vid": "33E4",
        "pid": "5404",
        "wired_pid": "5403"
      },
      {
        "vid": "33E4",
        "pid": "5704",
        "wired_pid": "5703"
      },
      {
        "vid": "33E4",
        "pid": "5904",
        "wired_pid": "5903"
      },
      {
        "vid": "33E4",
        "pid": "00AA",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "001A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "feature_len": 65,
      "ignore_usage_page": true,
      "require_pid_hit": true
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 02 8F 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          1,
          161
        ],
        [
          2,
          2
        ],
        [
          3,
          143
        ]
      ],
      "level": {
        "offset": 6
      },
      "charging": {
        "offset": 5,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ninjutso-sora-v2": {
    "schema_version": 1,
    "label": "Ninjutso Sora V2 鼠标",
    "vendor": "Ninjutso",
    "keywords": "Ninjutso Sora V2 鼠标",
    "notes": "mouse_tray/2.4G-viewer：1915:AE1C，FFA0:0001，Feature 5/32B，05 15 00 00 01；level[9]、charging[10]。 myfinder 2.3.0 补 1915:AE13/AE15（有线/8K 需 Report 4 74B/704B 动态路由，当前仅登记身份，协议待后续核对）。",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "AE1C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE11",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE8A",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE8C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE12",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE14",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE16",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE13",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AE15",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "05 15 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 32,
      "in_len": 32,
      "report_id": 5
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          5
        ]
      ],
      "level": {
        "offset": 9
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "flydigi-apex5": {
    "schema_version": 1,
    "label": "飞智 Flydigi APEX5 手柄",
    "vendor": "飞智 Flydigi",
    "keywords": "Flydigi APEX5 手柄",
    "notes": "myfinder：37D7:2501，FFA0:0001，report 3/4 32B；03 5A A5 01 02 03；level[12] 0..5×20。",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2501",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "03 5A A5 01 02 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 32,
      "in_len": 32,
      "report_id": 3,
      "read_matching": true
    },
    "response": {
      "exact_length": 32,
      "markers": [
        [
          0,
          4
        ],
        [
          1,
          90
        ],
        [
          2,
          165
        ],
        [
          3,
          1
        ],
        [
          4,
          1
        ],
        [
          5,
          0
        ],
        [
          6,
          128
        ]
      ],
      "status": {
        "offset": 7,
        "ok_values": [
          1,
          2
        ]
      },
      "level": {
        "offset": 12,
        "min": 0,
        "max": 5,
        "scale": 20,
        "mask": 15
      },
      "charging": {
        "offset": 12,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "flydigi-new": {
    "schema_version": 1,
    "label": "飞智 Flydigi 新架构手柄",
    "vendor": "飞智 Flydigi",
    "keywords": "Flydigi 手柄 新架构手柄",
    "notes": "myfinder：37D7:2502，FFA0:0001，00 5A A5 01 02 00；level[11] 0..10×10。",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2502",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 5A A5 01 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 32,
      "in_len": 32,
      "read_matching": true
    },
    "response": {
      "min_length": 31,
      "markers": [
        [
          0,
          90
        ],
        [
          1,
          165
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 11,
        "min": 0,
        "max": 10,
        "scale": 10,
        "mask": 15
      },
      "charging": {
        "offset": 11,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "flydigi-vader4": {
    "schema_version": 1,
    "label": "飞智 Flydigi 手柄（黑武士 / 八爪鱼等）",
    "vendor": "飞智 Flydigi",
    "keywords": "Flydigi Vader 4 Pro 手柄",
    "notes": "hurttttr：04B4:2412，FFA0:0001，interface 2，05 EC；level[11] 0..5×20；2.4G 充电位固件不下发。",
    "known_ids": [
      {
        "vid": "04B4",
        "pid": "2412",
        "wired_pid": ""
      }
    ,
      {
        "vid": "04B4",
        "pid": "2410",
        "wired_pid": ""
      },
      {
        "vid": "04B4",
        "pid": "2411",
        "wired_pid": ""
      },
      {
        "vid": "04B4",
        "pid": "2413",
        "wired_pid": ""
      },
      {
        "vid": "04B4",
        "pid": "2414",
        "wired_pid": ""
      },
      {
        "vid": "04B4",
        "pid": "2415",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2410",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2411",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2412",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2413",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2414",
        "wired_pid": ""
      },
      {
        "vid": "04B5",
        "pid": "2415",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "05 EC 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 32,
      "in_len": 32,
      "report_id": 5,
      "read_matching": true
    },
    "response": {
      "min_length": 16,
      "markers": [
        [
          0,
          4
        ],
        [
          1,
          255
        ],
        [
          15,
          236
        ]
      ],
      "level": {
        "offset": 11,
        "min": 0,
        "max": 5,
        "scale": 20,
        "mask": 15
      },
      "charging": {
        "offset": 11,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-m-series": {
    "schema_version": 1,
    "label": "渴创 Keychron M1/M2/M3/M6/M7 鼠标",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron M1 M2 M3 M6 M7 鼠标",
    "notes": "keychron.cpp/ferloom：3434:D030/D031，usage 0x008C/0x0001，Feature 51/1001B，level[11]、charging[12]。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D030",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D031",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D032",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D033",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D035",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D036",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D03E",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D03B",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D03D",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D03F",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D044",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x008C",
      "usage": "0x0001",
      "interface": 1,
      "feature_len": 1001,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "51 06",
      "out_len": 1001,
      "in_len": 1001,
      "report_id": 81
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          81
        ],
        [
          1,
          6
        ],
        [
          2,
          1
        ],
        [
          4,
          52
        ],
        [
          5,
          52
        ]
      ],
      "status": {
        "offset": 2,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 11
      },
      "charging": {
        "offset": 12,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 5,
      "stable_count": 1,
      "request_timeout_ms": 600,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-m4": {
    "schema_version": 1,
    "label": "渴创 Keychron M4 鼠标",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron M4 鼠标",
    "notes": "keychron.cpp：3434:D043/D053/D048，64B output/input + 0xA1−sum；level[11]、charging[10]。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D043",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D053",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D048",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 01 00 81 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 1E",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 1,
        "end": 64,
        "target": 64,
        "out": "base_minus",
        "base": 161
      }
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          1
        ],
        [
          3,
          1
        ],
        [
          6,
          52
        ],
        [
          7,
          52
        ]
      ],
      "level": {
        "offset": 11,
        "min": 1,
        "max": 100
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 600,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-8k-receiver": {
    "schema_version": 1,
    "label": "渴创 Keychron 8K 接收器鼠标",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron 8K 接收器 鼠标 接收器鼠标",
    "notes": "keychron.cpp：3434:D028/D038，00 41 00 81 01…DE；level[11]、charging[10]=1。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D028",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D038",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 41 00 81 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 DE",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 1,
        "end": 64,
        "target": 64,
        "out": "base_minus",
        "base": 161
      }
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          65
        ],
        [
          3,
          1
        ]
      ],
      "level": {
        "offset": 11,
        "min": 1,
        "max": 100
      },
      "charging": {
        "offset": 10,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 600,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rongyuan-keyboard": {
    "schema_version": 1,
    "label": "容源 Rongyuan / VGN 2.4G 键盘",
    "vendor": "容源 Rongyuan",
    "keywords": "Rongyuan 容源 接收器 键盘 2.4G 键盘接收器",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实）与 wushuai0802 myfinder 43ea590 rongyuan.json（AGPL-3.0，仅取协议事实；C 级待实机验证）、battery-hub 2.1.4 gearhub.js（#372，0x08 为新固件校验 0xFF−0xF7，3151:5006 等需要）：3151 系列与 374A:A281/A272，FFFF:0002，interface 2，Feature 0/65B，00 F7 00 … frame[8]=0x08；回包 [0]=0、[1]&0xFE=0、[9]&0x01=0；键盘槽 [7]∈{1,3}（level[2]，在线 [4]==0 / 休眠 [4]==1）、鼠标槽 [7]==2（另一 profile）。清单另列 3151:4011/502B/5055、391D:2A05/2A07。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4011",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "502B",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5055",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A05",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A07",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4014",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4017",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4021",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4027",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4038",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5006",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5008",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5037",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5038",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "503D",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "503F",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5040",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5042",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4015",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5043",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A281",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A272",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "interface": 2,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          0
        ],
        [
          4,
          0
        ]
      ],
      "any_markers": [
        [
          [
            7,
            1
          ]
        ],
        [
          [
            7,
            3
          ]
        ]
      ],
      "level": {
        "offset": 2,
        "min": 1,
        "max": 100
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "astro-a50-gen5": {
    "schema_version": 1,
    "label": "ASTRO A50 Gen 5 / A50 X 耳机",
    "vendor": "ASTRO",
    "keywords": "Astro A50 Gen 5 A50 X 耳机",
    "notes": "myfinder：046D:0B1C，FF32:0074，report 02 cmd 06；level[6]、charging[8]。ferloom（GPL-3.0，仅取事实）：A50 X 046D:0B0B 同一请求与集合。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B1C",
        "wired_pid": ""
      },
      {
        "vid": "046D",
        "pid": "0B0B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF32",
      "usage": "0x0074",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 0C 03 00 06 0C 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 2,
      "read_matching": true
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          12
        ],
        [
          4,
          6
        ]
      ],
      "level": {
        "offset": 6
      },
      "charging": {
        "offset": 8,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-pulsefire-haste2": {
    "schema_version": 1,
    "label": "极度未知 HyperX Pulsefire Haste 2 无线鼠标",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Pulsefire Haste 2 无线鼠标",
    "notes": "myfinder：03F0:0D97/0F98，interface 2，FF00:0001，50 02；level[2]、charging[3]。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0D97",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0F98",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0AB5",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "06BF",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0CBD",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0DA0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "50 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 80,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          81
        ],
        [
          1,
          2
        ]
      ],
      "level": {
        "offset": 2
      },
      "charging": {
        "offset": 3,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "sony-inzone-h5": {
    "schema_version": 1,
    "label": "索尼 Sony INZONE H5 耳机",
    "vendor": "索尼 Sony",
    "keywords": "Sony INZONE H5 耳机",
    "notes": "myfinder：054C:0EBF，FF04:0002，64B report 02；level[14]、charging[13]。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0EBF",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF04",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 0C 01 00 FC 08 96 C3 41 04 01 02 00 A1 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 2,
      "read_matching": true
    },
    "response": {
      "min_length": 14,
      "markers": [
        [
          0,
          2
        ],
        [
          2,
          4
        ],
        [
          3,
          255
        ],
        [
          5,
          0
        ],
        [
          6,
          150
        ],
        [
          7,
          195
        ],
        [
          8,
          20
        ],
        [
          9,
          4
        ],
        [
          11,
          2
        ],
        [
          12,
          0
        ]
      ],
      "level": {
        "offset": 14
      },
      "charging": {
        "offset": 13,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "eweadn-s9-089d": {
    "schema_version": 1,
    "label": "前行者 EWEADN S9 鼠标",
    "vendor": "前行者 EWEADN",
    "keywords": "EWEADN S9 鼠标 前行者",
    "notes": "myfinder：089D:062F，FF01:0010，33B 00 30；level[13]、charging[12]。",
    "known_ids": [
      {
        "vid": "089D",
        "pid": "062F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0010",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 30 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 33,
      "in_len": 33,
      "report_id": 0,
      "read_matching": true
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          48
        ],
        [
          1,
          0
        ],
        [
          4,
          77
        ],
        [
          5,
          49
        ],
        [
          6,
          53
        ],
        [
          7,
          54
        ]
      ],
      "level": {
        "offset": 13
      },
      "charging": {
        "offset": 12,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "kysona-m600": {
    "schema_version": 1,
    "label": "Kysona / 狼蛛 / 红龙 2.4G 鼠标",
    "vendor": "Kysona",
    "keywords": "Kysona M600 Mercury 鼠标",
    "notes": "artnway/ferloom：3554:F57C/F57D/F5D5，FF02:0002，interface 1，17B，0x55−sum；level[6]、charging[7]。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F57C",
        "wired_pid": "F57D"
      },
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 17,
      "in_len": 17,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      }
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 7,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          4
        ]
      ],
      "level": {
        "offset": 6
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "aula-l9": {
    "schema_version": 1,
    "label": "狼蛛 AULA L9 Ultra / Ultra+ 鼠标",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA L9 Ultra 鼠标",
    "notes": "LargeAkon/vigil-watt：38A6:28FD，FFA8，0B 81 → 0A 81；level[18]、charging[17]。",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28FD",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28FB",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F1E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA8",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0B 81 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 19,
      "markers": [
        [
          0,
          10
        ],
        [
          1,
          129
        ]
      ],
      "level": {
        "offset": 18
      },
      "charging": {
        "offset": 17,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ajazz-ak870": {
    "schema_version": 1,
    "label": "黑爵 AJAZZ AK870 键盘",
    "vendor": "黑爵 AJAZZ",
    "keywords": "AJAZZ AK870 键盘 黑爵",
    "notes": "LargeAkon：3151:4011，FFFF:0002，Feature 0/65B，F7 08；level[2]、在线[4]=0，无充电位。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4011",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          0
        ],
        [
          4,
          0
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          0,
          1
        ]
      },
      "level": {
        "offset": 2
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rapoo-mt560-passive": {
    "schema_version": 1,
    "label": "雷柏 Rapoo MT560 鼠标",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo MT560 鼠标",
    "notes": "myfinder：24AE:1872，FF00:000E，被动 BB B0，187B；level[6]、充电未确认。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1872",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x000E",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 187
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          187
        ],
        [
          1,
          176
        ]
      ],
      "status": {
        "offset": 5,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 6
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "mchose-l7-pro-passive": {
    "schema_version": 1,
    "label": "迈从 MCHOSE L7 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE L7 Pro 鼠标 迈从",
    "notes": "Fan4Metal：5253:1020/00B0，FF01:0001，被动 0x13/0x1D，整帧取反；level[5]、wired[4]。",
    "known_ids": [
      {
        "vid": "5253",
        "pid": "1020",
        "wired_pid": "00B0"
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "transform": "invert",
      "min_length": 6,
      "markers": [
        [
          0,
          236
        ],
        [
          1,
          226
        ]
      ],
      "level": {
        "offset": 5
      },
      "charging": {
        "offset": 4,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "aula-g9-passive": {
    "schema_version": 1,
    "label": "狼蛛 AULA G9 耳机",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA G9 耳机",
    "notes": "LargeAkon：38A6:0030，FFAB，被动 AB 47 4D 86；level[6]、charging[7]=2。",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "0030",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFAB",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          171
        ],
        [
          1,
          71
        ],
        [
          2,
          77
        ],
        [
          3,
          134
        ]
      ],
      "level": {
        "offset": 6
      },
      "charging": {
        "offset": 7,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-cf2-passive": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Flight 2 耳机",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Flight 2 耳机",
    "notes": "LargeAkon：03F0:0AC1，FF90:FF00，被动 FB 13；level[3]，充电需 FB 09 另帧。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0AC1",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0xFF00",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 3000
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          251
        ],
        [
          1,
          19
        ]
      ],
      "level": {
        "offset": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "asus-rog-cetra": {
    "schema_version": 1,
    "label": "华硕 ROG Cetra SpeedNova 耳机",
    "vendor": "华硕 ROG",
    "keywords": "ROG Cetra SpeedNova 耳机 华硕",
    "notes": "来源 g-helper 与 battery-hub 2.1.4（table.js）：0B05:1AD3，MI_03，FF00:0001，CC 12 07 电量（[6]/[7] 左/右耳，取 1..100 较低值）；CC 12 08 充电（[5]&0x03 非零，0xFF 视为未知）；FF AA 为 NAK/休眠，读取时跳过非目标帧。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AD3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CAC",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "write_mode": "set_output_report",
      "payload_hex": "CC 12 07",
      "out_len": 64,
      "in_len": 64,
      "steps": [
        {
          "action": "write",
          "payload_hex": "CC 12 07",
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "expect": [
            [
              0,
              204
            ],
            [
              1,
              18
            ],
            [
              2,
              7
            ]
          ],
          "wait_ms": 0
        },
        {
          "action": "write",
          "payload_hex": "CC 12 08",
          "optional": true,
          "wait_ms": 60
        },
        {
          "action": "read",
          "in_len": 64,
          "expect": [
            [
              0,
              204
            ],
            [
              1,
              18
            ],
            [
              2,
              8
            ]
          ],
          "optional": true,
          "wait_ms": 0
        }
      ]
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          204
        ],
        [
          1,
          18
        ],
        [
          2,
          7
        ]
      ],
      "level": {
        "offset": 6,
        "frame": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "frame": 1,
        "mask": 3,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "mchose-v9-pro2-headset": {
    "schema_version": 1,
    "label": "迈从 V9 Pro 2 耳机",
    "keywords": "V9 Pro 2 V9PRO2 MC 6011 FF07 迈从 MCHOSE 耳机",
    "vendor": "迈从 MCHOSE",
    "notes": "来源 M HUB MC 协议（myfinder-device-battery mchose_v9pro2）：FF07:0222、interface 3、report 0x55；请求 AA 01 00 01 00 01 0B 00 补零至 64；回包 55 AA 01…，[8] awake、[9] 低 7 位电量 / 最高位充电。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6011",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF07",
      "usage": "0x0222",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 01 00 01 00 01 0B 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 85
    },
    "response": {
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          170
        ],
        [
          2,
          1
        ],
        [
          5,
          0
        ],
        [
          6,
          1
        ],
        [
          7,
          11
        ]
      ],
      "exact_length": 64,
      "min_length": 64,
      "status": {
        "offset": 8,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 9,
        "nonzero": true,
        "mask": 128
      }
    }
  },
  "mchose-r9-headset": {
    "schema_version": 1,
    "label": "迈从 R9 耳机",
    "keywords": "R9 MC 6013 FF07 迈从 MCHOSE 耳机",
    "vendor": "迈从 MCHOSE",
    "notes": "来源 M HUB MC 协议（myfinder-device-battery mchose_v9pro2）：R9 3837:6013 同帧，FF07:0222、report 0x55；interface 未确认，不按接口过滤。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6013",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF07",
      "usage": "0x0222",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 01 00 01 00 01 0B 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 85
    },
    "response": {
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          170
        ],
        [
          2,
          1
        ],
        [
          5,
          0
        ],
        [
          6,
          1
        ],
        [
          7,
          11
        ]
      ],
      "exact_length": 64,
      "min_length": 64,
      "status": {
        "offset": 8,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 9,
        "nonzero": true,
        "mask": 128
      }
    }
  }
}"#;

/// C 类第三批（2026-12-04）：A/B 证据等级的被动监听协议。
/// 全部零写入、零设备电量负担。来源与许可见各条 `notes`；VXE 侧均未实机验证。
const COMMUNITY3_JSON: &str = r#"{
  "rapoo-vt3pro-passive": {
    "schema_version": 1,
    "label": "雷柏 Rapoo VT3 Pro（旧协议）鼠标",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo 雷柏 VT3 Pro 鼠标 旧协议",
    "notes": "来源 artnway/WirelessBatteryRings（GPL-3.0，仅取协议事实）：24AE:1215 接收器 / 4415 线，7B 被动帧 BB B0 [mode][dpiL][dpiH][state][pct]；pct=0x7F 表示未知，靠 level.max=100 排除。state 语义未公开，故不出充电态。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1215",
        "wired_pid": "4415"
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 7
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          187
        ],
        [
          1,
          176
        ]
      ],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "jbl-quantum-passive": {
    "schema_version": 1,
    "label": "JBL Quantum 910 / TWS / 350 耳机",
    "vendor": "JBL",
    "keywords": "JBL Quantum 910 TWS 350 耳机",
    "notes": "来源 LargeAkon/WirelessBattery 与 myfinder（AGPL-3.0，仅取协议事实）：0ECB:2088 / 208A，FF13:0001，接收器主动推送 report 0x08，零发送；[1] 为电量，无充电位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "2088",
        "wired_pid": ""
      },
      {
        "vid": "0ECB",
        "pid": "208A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 30,
      "initial_wait_ms": 3000
    },
    "response": {
      "min_length": 2,
      "markers": [
        [
          0,
          8
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "sony-pulse-passive": {
    "schema_version": 1,
    "label": "索尼 Sony INZONE H7 / H9 耳机",
    "vendor": "索尼 Sony",
    "keywords": "Sony 索尼 PULSE 3D Gold Platinum 耳机",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）：054C:0D5E / 12BA:0035 / 12BA:0050，FF01:0020，零写入被动 Input B0 8B；[3] 电量、[4]&0x08 为在线标志（不是充电位，故不出充电态）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0D5E",
        "wired_pid": ""
      },
      {
        "vid": "12BA",
        "pid": "0035",
        "wired_pid": ""
      },
      {
        "vid": "12BA",
        "pid": "0050",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0E4C",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0EC0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0020",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 30,
      "initial_wait_ms": 3000
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          176
        ],
        [
          1,
          139
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "dualsense-usb-passive": {
    "schema_version": 1,
    "label": "索尼 Sony DualSense / DualSense Edge 手柄（USB）",
    "vendor": "索尼 Sony",
    "keywords": "Sony 索尼 DualSense Edge 手柄 PS5",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 HaloBattery（MIT）：054C:0CE6 / 0DF2，零写入读常规输入报告；USB report 0x01 的 [53] 低 4 位为 0..10 档（×10%）、高 4 位为状态。蓝牙 report 0x31 需 CRC32 且要先读一次校准 report 05，属多步请求，留待后续批次。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0CE6",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0DF2",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 10,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 54,
      "markers": [
        [
          0,
          1
        ]
      ],
      "level": {
        "offset": 53,
        "encoding": "u8",
        "min": 0,
        "max": 10,
        "scale": 10,
        "add": 0,
        "mask": 15
      },
      "charging": {
        "offset": 53,
        "nonzero": true,
        "mask": 240
      }
    }
  },
  "dualshock4-usb-passive": {
    "schema_version": 1,
    "label": "索尼 Sony DualShock 4 手柄（USB）",
    "vendor": "索尼 Sony",
    "keywords": "Sony 索尼 DualShock 4 DS4 手柄 PS4",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 LargeAkon：054C:05C4 / 09CC / 0BA0，零写入；USB report 0x01 的 [30]&0x0F ×10% 为电量、高 4 位非 0 为充电。蓝牙 report 0x11 @[32] 留待后续批次。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "05C4",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "09CC",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0BA0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 10,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 31,
      "markers": [
        [
          0,
          1
        ]
      ],
      "level": {
        "offset": 30,
        "encoding": "u8",
        "min": 0,
        "max": 10,
        "scale": 10,
        "add": 0,
        "mask": 15
      },
      "charging": {
        "offset": 30,
        "nonzero": true,
        "mask": 240
      }
    }
  },
  "eightbitdo-passive": {
    "schema_version": 1,
    "label": "八位堂 8BitDo 手柄",
    "vendor": "八位堂 8BitDo",
    "keywords": "8BitDo 八位堂 SF30 SN30 Pro Ultimate 手柄",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 HaloBattery（MIT）：2DC8 系列，被动 report 1；[14] 低 7 位为电量、bit7 为充电。Pro 3 走 report 4，现有 schema 的 markers 是 AND 语义无法同时接受两种 report id，故靠 markers 只认 report 1，Pro 3 待 any_markers 落地后再补。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2DC8",
        "pid": "6000",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6100",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6001",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6101",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6003",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6006",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6009",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6012",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "6011",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "202F",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "310B",
        "wired_pid": ""
      }
    ,
      {
        "vid": "2DC8",
        "pid": "3106",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 10,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          1
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 14,
        "nonzero": true,
        "mask": 128
      }
    }
  },
  "mchose-a7v2-input-passive": {
    "schema_version": 1,
    "label": "迈从 MCHOSE A7 V2 Ultra+ 鼠标（输入报告变体）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 A7 V2 Ultra 鼠标",
    "notes": "来源 huaimuv1llain/WirelessBattery 与 fan4Metal/mouse_tray：3837:100B，FF01:0001，被动输入报告首字节 0x13，payload 全按位取反——取反后 payload[0]==0xE2、payload[3] 充电、payload[4] 电量（对应整包下标 1/4/5）。与主动 Feature 0x11 的 mchose-a7-v3 协议互不冲突（该 PID 未被其认领）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 65
    },
    "passive": {
      "stale_after_s": 30,
      "initial_wait_ms": 3000
    },
    "response": {
      "min_length": 6,
      "transform": "invert",
      "markers": [
        [
          1,
          226
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "nonzero": true
      }
    }
  }
}"#;

/// D 类第一批（2026-12-04）：A/B 证据等级的主动问答协议（Output→Input）。
/// 每条 `notes` 写明来源与许可；VXE 侧均未实机验证。
const COMMUNITY4_JSON: &str = r#"
{
  "logitech-g325": {
    "schema_version": 1,
    "label": "罗技 Logitech G325 耳机",
    "vendor": "罗技 Logitech",
    "keywords": "Logitech 罗技 G325 耳机",
    "notes": "来源 HaloBattery（MIT）：046D:0B21，FFA0:0001 iface3，64B Output 50 23 0B 00 03 1A 00 03 00 07 0A…；byte12 电量、byte13 00 放电 / 02 充电。不走 HID++。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B21",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "50 23 0B 00 03 1A 00 03 00 07 0A 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 14,
      "level": {
        "offset": 12,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 13,
        "when_charging": 2
      }
    }
  },
  "logitech-centurion": {
    "schema_version": 1,
    "label": "罗技 Logitech Centurion 桥接耳机（G522 LIGHTSPEED / G PRO X 3 LIGHTSPEED / ASTRO A20 X）",
    "vendor": "罗技 Logitech",
    "keywords": "Logitech 罗技 G522 LIGHTSPEED G PRO X 3 LIGHTSPEED ASTRO A20 X Centurion 0B18 0B45 0B35 0B2E FFA0 耳机",
    "notes": "来源 BrimDeck Brands/LogitechCenturion.cs（Apache-2.0，仅取协议事实）与 HeadsetControl logitech_centurion_protocol.hpp / logitech_g522_lightspeed.hpp / logitech_astro_a20x.hpp（GPL，仅取协议事实）、ferloom logitech_prox2.rs：046D Centurion 0x50/0x23 新式帧（FFA0:0001，64B）：G522 LIGHTSPEED 0B18（接口 3，桥接）、G PRO X 3 LIGHTSPEED 0B45（接口 3，桥接）、ASTRO A20 X 0B35（接口 5，桥接）与线材 0B2E（接口 3，直连）；帧 50 23 <len> <flags=0> <payload>，len=flags+payload，payload=[feature index, function<<4|swId(0x01), params]；根索引 0 function 0 查特性 ID（参数高字节在前），回答 [index,type,version]（index 0/FF 为无）；电量特性 0x0104 function 0 返回 [percent,rounded,state]，state 0 电池 / 1、2 充电 / 3 充满（视为充电）；桥特性 0x0003 function 1 发送给耳机：payload=[bridge,0x11,length_hi,length_lo,0x00,index,fn,params]，桥确认 [bridge,0x11]，耳机应答 [bridge,0x10,len_hi,len_lo,0x00,index,fn,data]（内层 FF 为错误），[bridge,0x00,0x00,connected] 上下线（0 离线），[FF,bridge,0x11,code] 拒绝，桥 function 0 状态 [..,count_hi,count_lo,..] 计数 0 为无耳机；仅发送特性查询、电量读取和桥状态查询，只读。旧式 PRO X 2 0AF7 仍由 logitech-pro-x2-lightspeed 支持，G325 0B21 仍由 logitech-g325 支持。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B18",
        "wired_pid": ""
      },
      {
        "vid": "046D",
        "pid": "0B45",
        "wired_pid": ""
      },
      {
        "vid": "046D",
        "pid": "0B35",
        "wired_pid": "0B2E"
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "50 23 05 00 00 01 00 03",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "markers": [
        [0, 80],
        [1, 35],
        [3, 0]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1500,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-blackshark-v3": {
    "schema_version": 1,
    "label": "雷蛇 Razer BlackShark V3 / V3 Pro / V3X 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 BlackShark V3 Pro V3X 耳机",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）、battery-hub 2.1.4 与 myfinder（AGPL-3.0，仅取协议事实）：1532:0576/0577/0579/057A（V3 / V3 Pro）、0A4E/0A55（V3 Pro Xbox 线与接收器）、0A51/0A58（V3 Xbox 线与接收器）、101B/101C/101E/101F（V3 Pro/V3 PlayStation 线与接收器），FF14:0001，64B Output 02、末字节 XOR(0..61)。native 读取先 class 0x21 取 [13] 电量（[0]=02 [1]=02 [2]=60 [10]=0x21 [11]∈{1,2} [12]=01），再 class 0x2A 取 [13]==1 充电（失败仅保留电量）；有线 PID（0576/0579/0A4E/0A51/101C/101F）先域 0x00 回退 0x80，无线相反。057C/057D 等 V3 X 另见 razer-blackshark-v3x。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0576",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0577",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0579",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "057A",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A55",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A4E",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A51",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A58",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "101B",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "101C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "101E",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "101F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF14",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 00 60 00 00 00 04 00 00 80 21 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 C7 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          2
        ],
        [
          10,
          33
        ],
        [
          12,
          1
        ]
      ],
      "status": {
        "offset": 11,
        "ok_values": [
          1,
          2
        ]
      },
      "level": {
        "offset": 13,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 14,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last",
      "min_interval_s": 300
    }
  },
  "corsair-void-legacy": {
    "schema_version": 1,
    "label": "海盗船 Corsair Void / HS70 / HS80 耳机",
    "vendor": "海盗船 Corsair",
    "keywords": "Corsair 海盗船 Void Elite HS70 HS80 耳机",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 battery-hub 2.1.4 table.js（1B1C:1B1C 列入 Corsair Void and Virtuoso，FFC5:0001 interface 3；上游未标注该 PID 实机确认）：1B1C 系列，Output C9 64；[2] 电量（bit7 为麦克风位）、[4] 状态。具体 PID 清单随固件变化，暂按 VID 通配 + FF00 集合匹配。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B1C",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A55",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A51",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A52",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A14",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A16",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A17",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A1D",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A1A",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A38",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A4F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A2B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A75",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A56",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B27",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B2A",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B23",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B29",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "C9 64",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 4,
        "ok_values": [
          1,
          2,
          4,
          5
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 4,
        "nonzero": true,
        "mask": 4
      }
    }
  },
  "audeze-maxwell": {
    "schema_version": 1,
    "label": "Audeze Maxwell / Maxwell 2 耳机",
    "vendor": "Audeze",
    "keywords": "Audeze Maxwell 2 耳机 Skullcandy PLYR Crusher SLYR 耳机",
    "notes": "来源 BrimDeck 清单（Apache-2.0）与 HaloBattery（MIT）：3329:4B18/4B19/4B1A/4B28/4B29，FF13:0001 62B，Airoha RACE 06 07 80 05 5A 03 00 D6 0C 00；r[1] 电量、r[2]==0x80 为门禁。分片重组未做，长帧设备可能读不到。battery-hub @ 3dbfdd4 src/main/hid/drivers/audeze.js 14–19/38 行（Skull-HQ 3.3.1）：Skullcandy 同族 34F0:5320（Crusher Xbox / PLYR 720X）、3311（PLYR）、3221（SLYR Xbox）、3223（SLYR PS）走同一 Airoha RACE 0CD6 帧，除 3210/5310 外上游未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3329",
        "pid": "4B18",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B19",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B1A",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B28",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B29",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B1E",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "3210",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "5310",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "5320",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "3311",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "3221",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "3223",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "0072",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4BA8",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4BA9",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00EE",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00F0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 07 80 05 5A 03 00 D6 0C 00",
      "out_len": 62,
      "in_len": 62,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "status": {
        "offset": 2,
        "ok_values": [
          128
        ]
      },
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "akg-n9-hybrid": {
    "schema_version": 1,
    "label": "AKG N9 Hybrid 耳机",
    "vendor": "AKG",
    "keywords": "AKG N9 Hybrid 耳机",
    "notes": "来源 BrimDeck 清单（Apache-2.0）与 LargeAkon：0ECB:20D9，FF13:0001 62B（路径含 &mi_03&col02#），Airoha RACE 06 07 80 05 5A 03 00 D6 0C 00；回包 [0]=07 [2]=80 [3..] RACE 流，单帧电量消息 05 5D 03 00 D6 0C 00 00 <电量>，[11] 电量。多包分片拼接未做。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "20D9",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 07 80 05 5A 03 00 D6 0C 00",
      "out_len": 62,
      "in_len": 62,
      "read_matching": true
    },
    "response": {
      "min_length": 12,
      "exact_length": 62,
      "markers": [
        [
          0,
          7
        ],
        [
          2,
          128
        ],
        [
          3,
          5
        ],
        [
          4,
          93
        ],
        [
          7,
          214
        ],
        [
          8,
          12
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "sony-inzone-h9-ii": {
    "schema_version": 1,
    "label": "索尼 Sony INZONE H9 II 耳机",
    "vendor": "索尼 Sony",
    "keywords": "Sony 索尼 INZONE H9 II 耳机",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 vigil-watt（MIT）：054C:0FA8，FF04 64B report 02，必须走控制传输 SET_REPORT（写中断 OUT 只回显）；[13] 充电、[14] 电量、0xFF 关机。tid 暂固定 0x01。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0FA8",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF04",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 0C 01 00 FC 08 96 C3 41 04 01 01 00 A0",
      "out_len": 64,
      "in_len": 64,
      "write_mode": "set_output_report",
      "read_matching": true
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          2
        ],
        [
          2,
          4
        ],
        [
          6,
          150
        ],
        [
          7,
          195
        ],
        [
          9,
          4
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 13,
        "nonzero": true
      }
    }
  },
  "angry-miao-am-infinity": {
    "schema_version": 1,
    "label": "怒喵 Angry Miao AM Infinity .97 / 8K 鼠标",
    "vendor": "怒喵 Angry Miao",
    "keywords": "Angry Miao 怒喵 AM Infinity 8K 鼠标",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）与 ai-periph-monitor（标注用户日志确认）：0E8D:0880/0703，FF13:0001 OUT06/IN07 62B，RACE_GET_BATTERY 0x30CF 帧 06 06 80 05 5A 02 00 CF 30。RACE 分片重组未做。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0E8D",
        "pid": "0880",
        "wired_pid": ""
      },
      {
        "vid": "0E8D",
        "pid": "0703",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 06 80 05 5A 02 00 CF 30",
      "out_len": 62,
      "in_len": 62,
      "read_matching": false
    },
    "response": {
      "min_length": 3,
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "thunderobot-ml903": {
    "schema_version": 1,
    "label": "雷神 THUNDEROBOT ML903 NearLink Se 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "keywords": "Thunderobot 雷神 ML903 NearLink 鼠标",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）与 vigil-watt（MIT）：369B:0234，FFA0:0002 64B，A0 02 → 回 A1 02 + TLV；TLV 标签 0x0225 后一字节为电量，用 anchor 定位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0234",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0114",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0134",
        "wired_pid": ""
      },
      {
        "vid": "12D1",
        "pid": "10DD",
        "wired_pid": ""
      },
      {
        "vid": "12D1",
        "pid": "10DB",
        "wired_pid": ""
      },
      {
        "vid": "12D1",
        "pid": "10E5",
        "wired_pid": ""
      },
      {
        "vid": "12D1",
        "pid": "10E3",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0044",
        "wired_pid": "0043"
      },
      {
        "vid": "369B",
        "pid": "0144",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0014",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0023",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "00B3",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0184",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0304",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FF99",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FF9F",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FF93",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FF9B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FF9D",
        "wired_pid": ""
      },
      {
        "vid": "A8A9",
        "pid": "2222",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "186A",
        "wired_pid": ""
      },
      {
        "vid": "12D1",
        "pid": "10D8",
        "wired_pid": ""
      },
      {
        "vid": "3973",
        "pid": "0213",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01D3",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "6426",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "6D26",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "6D25",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "642D",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "642E",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "6438",
        "wired_pid": ""
      },
      {
        "vid": "7768",
        "pid": "642C",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0024",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "A0 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "exact_length": 64,
      "markers": [
        [
          0,
          161
        ],
        [
          1,
          2
        ]
      ],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "anchor": {
          "pattern": "02 25",
          "offset": 2
        }
      }
    }
  },
  "mojhon-gale2": {
    "schema_version": 1,
    "label": "墨将 MOJHON 烈风2 GALE2 手柄",
    "vendor": "墨将 MOJHON",
    "keywords": "MOJHON 墨将 烈风2 GALE2 手柄",
    "notes": "来源 vigil-watt（MIT，有原始抓包）与 LargeAkon：E2B7:122C，FFAB，A5 帧 A5 04 <寄存器> <校验>（校验 = 除末字节外求和 & 0xFF），必须写满 65B、帧从下标 1 起；寄存器 0x04：payload[0] 电量、payload[1] 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "E2B7",
        "pid": "122C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFAB",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 A5 04 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": false,
      "checksum": {
        "algo": "sum8",
        "start": 1,
        "end": 4,
        "target": 4,
        "endian": "little",
        "out": "raw",
        "zero_target": true
      }
    },
    "response": {
      "min_length": 4,
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "nonzero": true
      }
    }
  },
  "lofree-flow": {
    "schema_version": 1,
    "label": "洛斐 Lofree Flow Lite84 / Hyzen 键盘",
    "vendor": "Lofree",
    "keywords": "Lofree Flow Lite84 Hyzen 键盘 3554 FA0A",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）、HaloBattery（MIT）与 battery-hub 2.1.4 table.js：05AC:024F / 388D:0025 / 3554:FA0A（battery-hub 标注为 2.4G Wireless Receiver，与 05AC:024F 同 lofreeSteps；上游该 PID 未单独实机确认），FF02:0002 report 08 17B，请求 08 04 00 00 00 80 + frame[16] = 0x55 − sum；[6] 电量、[7] 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      },
      {
        "vid": "388D",
        "pid": "0025",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FA0A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 80 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 17,
      "in_len": 17,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      }
    },
    "response": {
      "min_length": 17,
      "exact_length": 17,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          4
        ],
        [
          2,
          0
        ]
      ],
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "when_charging": 1
      }
    }
  },
  "jd-keychron-link-km": {
    "schema_version": 1,
    "label": "京东京造无线鼠标（Keychron Link-KM 代工）",
    "vendor": "京东京造",
    "keywords": "京东京造 Keychron Link-KM 鼠标",
    "notes": "来源 hurttttr/WirelessBattery（MIT，实测抓包）：362D:D107，FFC1:0001 64B，写 B3 06 → 读 B4 06；frame[20] 低 7 位为电量、bit7 为充电——必须 & 0x7F，否则充电时读成 156。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D107",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC1",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    }
  },
  "ajazz-ak820-max-plus": {
    "schema_version": 1,
    "label": "黑爵 AJAZZ / 攻击鲨 / 狼途 2.4G 键盘",
    "vendor": "黑爵 AJAZZ",
    "keywords": "AJAZZ 黑爵 AK820 Max Plus AK108 V2 AK820 AK820 MAX LANGTU 狼途 T75 键盘 1A2C 8FFF A071 A143 A128 A206 A207 A208",
    "notes": "来源 ai-periph-monitor 与 ferloom（GPL-3.0，仅取协议事实）：1A2C:8FFF，FF02:0002 65B，00 AA 55 CC 33 0E；[6] 电量、[7] ∈ {1 无线, 3 USB}（不是充电位，故不出充电态）。VXE 侧未实机验证。 同帧补 BrimDeck Shinetek.cs 键盘：1A2C:A071 LANGTU T75、A143 AJAZZ AK108 V2、A128 AJAZZ AK820、A206/A207/A208 AJAZZ AK820 MAX；回包 AA 55 CC 33 0E <percent> <link> <charging>，raw[6] 电量、[7] 链路 1 接收器/3 有线、[8]=1 充电（BrimDeck Shinetek.cs；原 notes 的 [7] 是链路位）。",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A034",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A036",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A071",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A143",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A128",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A206",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A207",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A208",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 55 CC 33 0E",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "status": {
        "offset": 7,
        "ok_values": [
          1,
          3
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 8,
        "when_charging": 1
      }
    }
  },
  "sonix-keyboard": {
    "schema_version": 1,
    "label": "SONiX 方案 2.4G 键盘（RK R75 Pro / 狼蛛 F87ProV2D / AJAZZ MK87PRO 等）",
    "vendor": "SONiX 方案",
    "keywords": "SONiX RK R75 Pro 狼蛛 F87ProV2D AJAZZ MK87PRO 键盘",
    "notes": "来源 ai-periph-monitor 与 ferloom（GPL-3.0，仅取协议事实）：05AC:024F / 0C45:FEFE / 342D:E4xx / 36B0:30xx / 0DB0:0CA0，FF60:0x0061 33B，00 20 01 + 29×0 + 21；回包 [1]=0x20 状态校验（00 55 01 通用应答报状态不符），[4] 电量（min 1，0 = 键盘关机/未就绪）。0C45:FEFC 为 AULA/狼途 HFD 接收器（AA 10 18），已迁至 aula-hfd-2g4-keyboard。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      },
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "0CA0",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E479",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E489",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E411",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E485",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4BC",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4C2",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E407",
        "wired_pid": ""
      },
      {
        "vid": "388D",
        "pid": "0003",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "30BD",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E51A",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E487",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E537",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "3245",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E49F",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "8A8F",
        "wired_pid": ""
      },
      {
        "vid": "55D4",
        "pid": "0664",
        "wired_pid": ""
      },
      {
        "vid": "FFFE",
        "pid": "003D",
        "wired_pid": ""
      },
      {
        "vid": "FFFE",
        "pid": "0047",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1053",
        "wired_pid": ""
      },
      {
        "vid": "6D66",
        "pid": "8888",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1151",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1193",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11FF",
        "wired_pid": ""
      },
      {
        "vid": "6D66",
        "pid": "8572",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3122",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4C5",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E471",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "32F5",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3035",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3005",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "EA80",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E554",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4D2",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4D3",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E4E3",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E494",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E538",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E453",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E406",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E421",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E50A",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E543",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "300E",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "30A9",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "30C3",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "30CC",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "30DB",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "3265",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E40B",
        "wired_pid": ""
      },
      {
        "vid": "1EA7",
        "pid": "CED3",
        "wired_pid": ""
      },
      {
        "vid": "222C",
        "pid": "111C",
        "wired_pid": ""
      },
      {
        "vid": "28E9",
        "pid": "3199",
        "wired_pid": ""
      },
      {
        "vid": "28E9",
        "pid": "CB0C",
        "wired_pid": ""
      },
      {
        "vid": "28E9",
        "pid": "CB66",
        "wired_pid": ""
      },
      {
        "vid": "3869",
        "pid": "63E1",
        "wired_pid": ""
      },
      {
        "vid": "3869",
        "pid": "7C18",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "0303",
        "wired_pid": ""
      },
      {
        "vid": "514B",
        "pid": "4D02",
        "wired_pid": ""
      },
      {
        "vid": "A1C3",
        "pid": "B0BB",
        "wired_pid": ""
      },
      {
        "vid": "0C45",
        "pid": "FEFD",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 20 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 21",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          32
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 800,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "evision-keyboard": {
    "schema_version": 1,
    "label": "Evision 方案 2.4G 键盘（WOB Rainy75 / Wave75 / 多彩 M618XSD 等）",
    "vendor": "Evision 方案",
    "keywords": "Evision WOB Rainy75 Wave75 多彩 M618XSD 键盘",
    "notes": "来源 LargeAkon：320F，FF1C:0x0092 64B，快路径（VGN/ATK/V98）arg=0、cs=~sum(bytes[3:])、每帧 1.2s，回包 [7] 状态（0 有效 / 0xFF 休眠）、[8] 电量 1..100、[9] 充电。Rainy75/Wave75 慢路径（rainy75-keyboard profile）改按 ferloom evision.rs：固定 04 20 00 1A 06（seq/校验 0x0020、arg=6），20s 窗口每 1.5s 重发、发送前系统空闲 ≥500ms，回包 [8] 1..100、[9] ≤2，后台线程缓存；详见 rainy75-keyboard。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "226F",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "22FB",
        "wired_pid": ""
      },
      {
        "vid": "3233",
        "pid": "0018",
        "wired_pid": ""
      },
      {
        "vid": "3233",
        "pid": "001A",
        "wired_pid": ""
      },
      {
        "vid": "3233",
        "pid": "001C",
        "wired_pid": ""
      },
      {
        "vid": "3783",
        "pid": "9001",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "5048",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "511C",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "22AA",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "5152",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "50BD",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "50A0",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "50C1",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "50E5",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "5125",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "614B",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "61A2",
        "wired_pid": ""
      },
      {
        "vid": "2717",
        "pid": "50A9",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "407B",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "7065",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "7063",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "7067",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D00F",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "225B",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "228A",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "2260",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "2284",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "225F",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "2261",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "227C",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "222F",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "2298",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "22B5",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "22AF",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "2275",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "6197",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "6198",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "627F",
        "wired_pid": ""
      },
      {
        "vid": "3879",
        "pid": "1110",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00BD",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00C1",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00C3",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00C5",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00C7",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "0903",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "50C3",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 E5 FF 1A 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 7,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last",
      "min_interval_s": 60
    }
  },
  "aula-f75-f87pro": {
    "schema_version": 1,
    "label": "狼蛛 AULA F75 / F87 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 F75 F87 Pro 键盘",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）：3554:FA09，FF02:0002 20B report 0x13，cmd 0x4A、[19] = sum(0..18)；[5] 电量、[6] 状态（01 电池 / 10 插线）。与现有 mchose-kb 同族帧但集合不同。请求参数 PK=0x01 来源：用户反馈 3554:FA09 产品串 2.4G Wireless Receiver，会话 ACK 13 05 01 返回型号码 0x0156；myfinder/VGN HUB 共享 FA09 通用 4A 读法 13 4A 01（上游 aula.rs 在重试间交替 00/01）。RK R87 Pro 型号码 342 归属来自用户反馈与上游读法，VXE 侧未实机验证；若该固件忽略 0x4A 则为该型号不支持。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 20,
      "in_len": 20,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": true
      }
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 6,
        "ok_values": [
          1,
          16
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "eweadn-x87": {
    "schema_version": 1,
    "label": "前行者 EWEADN X87 / X87 Pro 键盘",
    "vendor": "前行者 EWEADN",
    "keywords": "EWEADN 前行者 X87 Pro 键盘",
    "notes": "来源 LargeAkon（仅取协议事实）与 ferloom 的 SONiX 键盘帧：0C45:FEFE，FF60:0x0061 33B，00 20 01 + 29×0 + 21；回包 [1]=0x20 状态校验（00 55 01 通用应答报状态不符），[4] 电量（min 1，0 = 键盘关机/未就绪）。与 sonix-keyboard 使用同一请求/回包规则，本条目保留用于兼容旧配置。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 20 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 21",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          32
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 800,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "hecate-g5-max": {
    "schema_version": 1,
    "label": "漫步者 HECATE G4 MAX / G5 Max 鼠标",
    "vendor": "漫步者 HECATE",
    "keywords": "HECATE 漫步者 G4 MAX G5 Max 鼠标",
    "notes": "来源 ai-periph-monitor（标注 100% 实测）与 myfinder（AGPL-3.0，仅取协议事实）：35BB:A22D（mi_03&col02）/ A00B·A228·A23F（无线 0xD0）/ A211·A229·A23E（有线 0xE0），FF02:0002 64B，D0 35 BB 01 00；[6] 电量、[7] 充电。禁发 ED 01（会爆音）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A22D",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A00B",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A228",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A23F",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A211",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A229",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A23E",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A226",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A22B",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A22C",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A217",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A008",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A239",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A213",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A220",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A221",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A250",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "D0 35 BB 01 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "exact_length": 64,
      "markers": [
        [
          0,
          208
        ],
        [
          1,
          53
        ],
        [
          2,
          187
        ],
        [
          4,
          0
        ],
        [
          5,
          1
        ]
      ],
      "status": {
        "offset": 7,
        "ok_values": [
          0,
          1
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "vgn-y2": {
    "schema_version": 1,
    "label": "VGN Y2 鼠标",
    "vendor": "VGN",
    "keywords": "VGN Y2 鼠标",
    "notes": "来源 LargeAkon：3554:FB56/FB57，FF02:0002 恰好 17/17，08 04，校验 = (85 − 前 15 字节和 − reportId) & 0xFF；整包偏移 [6] 电量、[7] 充电、[8..9] 电压 mV（0 与 >100 无效）。请求帧与回包均按同一校验核验。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB56",
        "wired_pid": "FB57"
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 17,
      "in_len": 17,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      }
    },
    "response": {
      "min_length": 17,
      "exact_length": 17,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          4
        ],
        [
          2,
          0
        ]
      ],
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "when_charging": 1
      }
    }
  },
  "mchose-gmouse": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G3 系列鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 G3 A G3 V2 A7e G7 鼠标 gmouse",
    "notes": "来源 aliezzzz/mchose-battery（MIT）与 EZ2.4G（MIT）：A8A5:2255 / A8A4 / 3837:418C·4042·4012·4013，FF01 / usage 0x10，65B Write [1..8] = 55 30 A5 0B 2E 01 01 01；回 AA 30：[+8] 电量、[+9] 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "A8A5",
        "pid": "2255",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "418C",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4042",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4012",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4013",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4245",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0010",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 30 A5 0B 2E 01 01 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          1,
          170
        ],
        [
          2,
          48
        ]
      ],
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    }
  },
  "beitop-kp-series": {
    "schema_version": 1,
    "label": "北通 BETOP KP20D / KP40D / KP50 / KP70 手柄",
    "vendor": "北通 BETOP",
    "keywords": "BETOP 北通 KP20D KP40D KP50 KP70 手柄",
    "notes": "来源 ai-periph-monitor 与 myfinder（AGPL-3.0，仅取协议事实）：20BC 14 个 SKU，FF00 / usage 3，64B，02 15（要求 [3:7] 非全零）；[2] 电量、[4] & 15 充电。与现有 beitong-kp40d 同协议，本条覆盖其余 SKU。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5159",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5170",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5166",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5164",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "514A",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5151",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5153",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5134",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5130",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "516E",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5160",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "5174",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "518B",
        "wired_pid": ""
      },
      {
        "vid": "20BC",
        "pid": "518D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0003",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 15",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          21
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "nonzero": true,
        "mask": 15
      }
    }
  },
  "flydigi-apex6": {
    "schema_version": 1,
    "label": "飞智 Flydigi 黑武士5 Pro 手柄",
    "vendor": "飞智 Flydigi",
    "keywords": "Flydigi 飞智 黑武士5 Pro Vader 5 Pro 手柄",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）与 _research_tmp/missing_b_1.md 3B 新架构帧：37D7:2401，FFA0:0001，32B，00 5A A5 01 02 00；回包须有 5A A5 01 标记，[11] 低 4 位为 0–5 档（×20%）、高 4 位 when_charging 0x10。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2401",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 5A A5 01 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 32,
      "in_len": 32,
      "read_matching": true
    },
    "response": {
      "min_length": 31,
      "markers": [
        [
          0,
          90
        ],
        [
          1,
          165
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 5,
        "scale": 20,
        "add": 0,
        "mask": 15
      },
      "charging": {
        "offset": 11,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}
"#;

/// D 类第二批（2026-12-04）：A/B 证据等级的 Feature 问答协议。
/// 每条 `notes` 写明来源与许可；VXE 侧均未实机验证。
const COMMUNITY5_JSON: &str = r#"{
  "razer-90b-feature": {
    "schema_version": 1,
    "label": "雷蛇 Razer 无线鼠标 / 键盘（90 字节 Feature）",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 Viper DeathAdder Basilisk BlackWidow 鼠标 键盘",
    "notes": "来源 quiet-battery（PolyForm，仅取协议事实）、OpenRazer、Vigil-watt、myfinder、LargeAkon、Voltide、artnway（GPL-3.0，仅取协议事实）、HaloBattery（MIT）：1532 约 90 个 PID，只开 MI00 + Feature 长度 91、零权限句柄；class 0x07、id 0x80 电量 / 0x84 充电，data-size 02，transaction id 0x1F，CRC = XOR(bytes[2..87])；args[1] 0..255。无线需 340ms settle。按 Feature 长度 91 匹配（不限定 usage page，ignore_usage_page=true）：真机 Viper V3 Pro SE 00DE/00DF 在 MI_00 0001:0002 91B，Viper V4 Pro 00E5/00E6 在 MI_03 000C:0001 91B（同设备 MI_04 FF13:0001 61B 是干扰通道不使用）；按 VID 通配收录，2026-12 补齐 10 个明确 PID（Viper V2/V3 Pro、DA V3 Pro、Basilisk V3 Pro），2026-12-23 补 Basilisk V3 Pro 35K 00CC/00CD/00D6；充电命令 0x84 已接入；2026-12-26 修正 91B 请求帧缺少前导 0x00（原帧整体左移 1 字节，真机回 status=0x05 NOT_SUPPORTED）：[0]=report ID 00、[1]=status 00、[2]=txid、[5]=protocol 00、[6]=data-size 02、[7]=class 07、[8]=80/84、[89]=CRC（XOR [3..89]）、[90]=reserved。2026-12-23 补 00E6（Viper V4 Pro）；2026-12-25 补 Viper V3 Pro SE 00DE/00DF 与 Viper V4 Pro 有线 00E5。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "006F",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0070",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0072",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0073",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00A5",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00A6",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00AA",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00AB",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B6",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B7",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C0",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C1",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C2",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C3",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "004C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0062",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0077",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0080",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009A",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00AF",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B0",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C4",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C5",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0574",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B8",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00BE",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00BF",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00CB",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00CC",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00CD",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00D6",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00D7",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0083",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "008F",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0090",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0094",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00A7",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00A8",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B4",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B9",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00E6",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00DE",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00DF",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00E5",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0095",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0082",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009B",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009D",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B5",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00BA",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00E0",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00E1",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "feature_len": 91,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "out_len": 91,
      "in_len": 91,
      "access": "zero",
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "00 00 1F 00 00 00 02 07 80 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 85 00",
          "wait_ms": 60
        },
        {
          "action": "get_feature",
          "in_len": 91,
          "wait_ms": 0,
          "expect": [
            [
              1,
              2
            ],
            [
              7,
              7
            ],
            [
              8,
              128
            ]
          ]
        },
        {
          "action": "set_feature",
          "payload_hex": "00 00 1F 00 00 00 02 07 84 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 81 00",
          "wait_ms": 60
        },
        {
          "action": "get_feature",
          "in_len": 91,
          "wait_ms": 0,
          "expect": [
            [
              1,
              2
            ],
            [
              7,
              7
            ],
            [
              8,
              132
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          1,
          2
        ],
        [
          7,
          7
        ],
        [
          8,
          128
        ]
      ],
      "level": {
        "offset": 10,
        "frame": 0,
        "encoding": "u8",
        "min": 0,
        "max": 255,
        "scale": 0.39215686274509803,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "frame": 1,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last",
      "min_interval_s": 300
    }
  },
  "mchose-a5-ax5-legacy": {
    "schema_version": 1,
    "label": "迈从 MCHOSE A5 / AX5 Pro 系列鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 A5 Pro AX5 Pro 鼠标",
    "notes": "来源 aliezzzz/mchose-battery（MIT）与 EZ2.4G（MIT）：VID 2023，PID F012/F013/F015–F019/F021–F026，MI02，Feature 65B [3]=02 [4]=02 [6]=83 → 等 50ms → GetFeature；[8] 电量、[7] 充电（0/1/2）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2023",
        "pid": "F012",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F013",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F015",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F016",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F017",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F018",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F019",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F021",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F022",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F023",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F024",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F025",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F026",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 9,
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "mchose-a7-compatible": {
    "schema_version": 1,
    "label": "迈从 MCHOSE 旧 A7 鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 A7 旧版 鼠标",
    "notes": "来源 aliezzzz/mchose-battery（MIT）与 offline-mchose（GPL-3.0，仅取协议事实）：5253:1021，Feature 0x11 21B，请求帧 21B 11 F9 FF×19（report ID 0x11 不取反，载荷 [0x06, 0×19] 全部 ^0xFF）→ 等 200ms → GetFeature；回包整帧 ^0xFF 后 [1]=06 命令回显、payload[9] 电量（整包下标 11）、payload[10] 充电（下标 12）；新固件直报 0–100；旧固件原始值 1–10 需 ×10，解析层对 ≤10 的原始字节兼容乘 10。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "5253",
        "pid": "1021",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "11 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
      "out_len": 21,
      "in_len": 21
    },
    "response": {
      "min_length": 13,
      "transform": "invert",
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "nonzero": true
      }
    }
  },
  "mchose-a7-v2-feature": {
    "schema_version": 1,
    "label": "迈从 MCHOSE A7 V2 Ultra / Pro / AX5 / L7 / M7 鼠标（Feature 0x11）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 A7 V2 Ultra Pro AX5 L7 M7 鼠标",
    "notes": "来源 Tensyd/mchose-battery（无 LICENSE，仅取协议事实）与 offline-mchose（GPL-3.0，仅取协议事实）：3837:100B，Feature 0x11，命令 06 反码 0xF9；应答整包按位取反后 [1]=0x06 命令回显、payload[9]（整包下标 11）电量、payload[10]（下标 12）充电。休眠时短 21B 请求会被忽略，必须发满 81B 才唤醒——本条按 81B 发（请求帧 11 F9 FF×79：report ID 0x11 不取反，其余 79 字节全反码；2026-12-26 修正尾字节由 00 改为 FF）。与 mchose-a7v2-input-passive、mchose-v2-protocol 共用 3837:100B，靠添加页的型号选择分流。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "11 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
      "out_len": 81,
      "in_len": 81
    },
    "response": {
      "min_length": 13,
      "transform": "invert",
      "markers": [
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "nonzero": true
      }
    }
  },
  "mchose-v2-protocol": {
    "schema_version": 1,
    "label": "迈从 MCHOSE A5 V3 / K7 V2 旧版 0x4D 协议（兼容保留）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 A5 V3 K7 V2 旧版 0x4D 兼容 鼠标",
    "notes": "来源 offline-mchose + battery-hub table.js:2426 + vigil-watt mchose.md §3.1–3.3，VXE 旧版兼容保留：原误将 3837:100B 认作 A5 V3，实际 100B 属 A7 V2 系列；A5 V3/K7 V2 现改挂 mchose-a7-v3。本 profile 仅兼容已保存旧配置的设备，已改为正确帧：FF01:0001 64 字节 4D 01 01 00 00 09 00 00 08（cmd 0x0900 只读电源查询，XOR）；回包长度≥21、[0]=4D、[4]=0、[5]=9，[8]==0xFF 未就绪跳过，[19] 充电非零（1 充电 / 2 满电），[20] 电量 1..100（0 无效/拒绝回显）。known_ids 清空以免抢占其它型号。VXE 侧未实机验证。",
    "known_ids": [],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4D 01 01 00 00 09 00 00 08",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          77
        ],
        [
          4,
          0
        ],
        [
          5,
          9
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "langtu-m8led": {
    "schema_version": 1,
    "label": "狼途 Langtu / 狼蛛 AULA 鼠标",
    "vendor": "狼途 Langtu",
    "keywords": "Langtu 狼途 M8LED PRO 鼠标",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实，标注实机验证）：B6A4:40C1，FF01:0001，Feature 06 41B，三步——GetFeature 同步握手 → SetFeature 06 00 00 81 <seq> 00 → 等 300ms → GetFeature；[10] & 0x7F 为电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "40C1",
        "wired_pid": ""
      }
    ,
      {
        "vid": "B6A4",
        "pid": "4101",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "steps": [
        {
          "action": "get_feature",
          "payload_hex": "06",
          "wait_ms": 0,
          "expect": [],
          "in_len": 41
        },
        {
          "action": "set_feature",
          "payload_hex": "06 00 00 81 00 00",
          "wait_ms": 300,
          "expect": [],
          "in_len": null
        },
        {
          "action": "get_feature",
          "payload_hex": "06",
          "wait_ms": 0,
          "expect": [],
          "in_len": 41
        }
      ]
    },
    "response": {
      "min_length": 11,
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      }
    }
  },
  "endgame-gear": {
    "schema_version": 1,
    "label": "Endgame Gear OP1w / XM2w 4K(v2) 鼠标",
    "vendor": "Endgame Gear",
    "keywords": "Endgame Gear OP1w XM2w 4K 鼠标",
    "notes": "来源 EZ2.4G（MIT）与 HaloBattery（MIT）：3367:1970/1968/1972/1982/1984，FF01:0002，Feature ≥64，Feature 0xA1 写 A1 B4 + 补零；要求 rep[1]==0x01，rep[16] 为电量（无充电位）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1970",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1968",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1972",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1982",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1984",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1961",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1960",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "A1 B4 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 17,
      "status": {
        "offset": 1,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 16,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "glorious-model-o2": {
    "schema_version": 1,
    "label": "奥丁 Glorious Model O 2 / D 2 PRO 鼠标",
    "vendor": "奥丁（俗称）Glorious",
    "keywords": "Glorious Model O 2 D 2 PRO 鼠标",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）：258A:2033/2034/2036，Feature 64B（id 0）[3]=02 [4]=02 [6]=83；[1] 状态（A1 醒 / A4 睡 / A0 唤醒）、[7] 充电、[8] 电量。VXE 侧未实机验证。 补 BrimDeck Glorious.cs：258A:201B/2035 Model O 2 PRO 4K/8K、201C/2036 Model D 2 PRO 4K/8K（2033/2034/201A 原有保留）；4K/8K 集合 usage page 0xFFFF、usage 0，旧接收器 usage 0/1 或 0xFFA0:0001，故放宽 usage 匹配；0x83 Feature 帧不变。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2033",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2034",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2036",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "201A",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "201B",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "201C",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2035",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": null,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          6,
          131
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          161
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "hitscan-hyperlight-x": {
    "schema_version": 1,
    "label": "Hitscan Hyperlight X / N 鼠标",
    "vendor": "Hitscan",
    "keywords": "Hitscan Hyperlight X N 鼠标",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）：3770:0136/0194，与 Glorious Model O 2 同 0x83 Feature 帧；[1] 状态、[7] 充电、[8] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3770",
        "pid": "0136",
        "wired_pid": ""
      },
      {
        "vid": "3770",
        "pid": "0194",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 9,
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "lamzu-inca": {
    "schema_version": 1,
    "label": "兰族 LAMZU Inca 鼠标",
    "vendor": "兰族 LAMZU",
    "keywords": "LAMZU 兰族 Inca 鼠标",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）与 fan4Metal/mouse_tray：37B0:0009/000F/0010（373E:001C/001D/001E 按上游 lamzu.cpp / HaloBattery 归 Maya X），FFFF:0000 iface2，Feature 65B（含 report ID 0，请求 00 00 00 02 02 00 83）→ 等 100ms → GetFeature；回包 [1]==A1、[4]==02、[6]==83、[7] 充电、[8] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0009",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "000F",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0010",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0000",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          1,
          161
        ],
        [
          6,
          131
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    }
  },
  "rongyuan-keyboard-2": {
    "schema_version": 1,
    "label": "容源 Rongyuan 2.4G 键盘接收器（扩展 PID）",
    "vendor": "容源 Rongyuan",
    "keywords": "Rongyuan 容源 键盘 接收器",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）、myfinder（AGPL-3.0，仅取协议事实）与 battery-hub 2.1.4 gearhub.js：3151:5038/4014/4017/4021 等，FFFF:0002，Feature 65B，00 F7 00 … frame[8]=0x08（带校验版 = 0xFF − 0xF7，新固件校验，旧固件忽略）；[2] 键盘电量、[3] 鼠标电量、[4][5] 离线位。与现有 rongyuan-keyboard 同协议，本条覆盖扩展 PID。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5038",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4014",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4017",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "4021",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 4,
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "epos-h3pro": {
    "schema_version": 1,
    "label": "音珀 EPOS H3PRO Hybrid 耳机",
    "vendor": "EPOS",
    "keywords": "EPOS H3PRO Hybrid 耳机",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实）与 ferloom（GPL-3.0，仅取协议事实）：1395:0303（2.4G）/ 0101（有线），FFFF:0001 IF3 107B，Feature 01 12 03（CRC8 = 0xA5）；先发 01 09 查在线（CRC8 = 0x7A）；value[0] 为 1..100。CRC8 算法未实现，请求帧校验暂缺。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0303",
        "wired_pid": "0101"
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "01 12 03",
      "out_len": 107,
      "in_len": 107
    },
    "response": {
      "min_length": 1,
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "epos-capricorn": {
    "schema_version": 1,
    "label": "音珀 EPOS Capricorn 耳机（H3PRO Hybrid / GSP 670 / GSA 70S / GTW 270 Hybrid / H3 Hybrid）",
    "vendor": "EPOS",
    "keywords": "EPOS 音珀 Sennheiser 森海塞尔 H3PRO Hybrid GSP 670 GSA 70S GTW 270 Hybrid H3 Hybrid 耳机 1395 0303 0101 0089 0300 008A 0301 009E 0102",
    "notes": "来源 BrimDeck Epos.cs（Apache-2.0，仅取协议事实）与 EPOS Gaming Suite 1.8.0.767 / HeadsetControl（GPL，仅取协议事实）：1395 精确产品 PID（0303/0101 H3PRO、0089/0300/008A GSP 670、0301 GSA 70S、009E GTW 270 Hybrid、0102 H3 Hybrid；不碰固件升级 PID 8089/808A/8300/8303）；厂商集合 usage page 0xFFFF/0xFFCD 或任意厂商页（>=0xFF00，兼容 Windows 高低字节互换）、usage 0x0001、OutputLength==107、InputLength>=19；报告 ID 固定 0x01，写入恰好 107 字节；请求帧 01 EB FE 01 00 04 00 <target LE> 04 00 <CRC8> 00 12 00 03 00，payload 12 00 03 00 的 CRC-8（多项式 0x07、初值 0xFF、MSB-first）=0xA5；target=5 问接收器背后的耳机，target=1 问线材/接收器自身；接收器只问 5、线材只问 1，GTW 270/H3 Hybrid 先 5 后 1（target 5 退回 from=1 仅判耳机未开，继续试 1）；应答校验 01 EB FE、len 为 4.. 偶数、13+len<=回包长、CRC 匹配、group 0x12 command 0x03，from==target-1 且 len==6 时取 LE u16 电量（<=100），target=5 且 from=1 判耳机未开/休眠；H3PRO（0303/0101）电量按 20% 步进上报（原样返回上报百分比）；只读电量查询，不发送设置/固件/事件命令。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0303",
        "wired_pid": "0101"
      },
      {
        "vid": "1395",
        "pid": "0089",
        "wired_pid": ""
      },
      {
        "vid": "1395",
        "pid": "0300",
        "wired_pid": "008A"
      },
      {
        "vid": "1395",
        "pid": "0301",
        "wired_pid": ""
      },
      {
        "vid": "1395",
        "pid": "009E",
        "wired_pid": ""
      },
      {
        "vid": "1395",
        "pid": "0102",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0001",
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "01 EB FE 01 00 04 00 05 00 04 00 A5 00 12 00 03 00",
      "out_len": 107,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 19,
      "markers": [
        [
          0,
          1
        ],
        [
          1,
          235
        ],
        [
          2,
          254
        ]
      ],
      "level": {
        "offset": 17,
        "encoding": "u16le",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "alienware-pro-wireless": {
    "schema_version": 1,
    "label": "外星人 Alienware Pro Wireless 键盘",
    "vendor": "外星人 Alienware",
    "keywords": "Alienware Pro Wireless 键盘 外星人 413C 211D Alienware Pro KB Gaming Receiver",
    "notes": "来源 BrimDeck Alienware.cs（Apache-2.0）、HaloBattery alienware.py（MIT，Alienware Command Center 6.14.54.0 USBPcap 与 #287 实机校验）及 Octans：413C:211D（产品串 Alienware Pro KB Gaming Receiver）为 Alienware Pro Wireless 键盘，不是 AW920H 耳机；FF00:0001 接口 1，Feature 65B；SetFeature 报告 0 写 00 0E A1 后补零，随后从 Input 报告读 0E A1 <percent> <state>（去掉可能的前导 0 报告 ID），percent 1..100，state 0x04 充电 / 0x00 电池。自定义 reader 按 FeatureListen 先写 Feature 再听 Input，不是 GetFeature。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "413C",
        "pid": "211D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 1,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 0E A1 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          14
        ],
        [
          1,
          161
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 4
      }
    }
  },
  "valkyrie-vk": {
    "schema_version": 1,
    "label": "瓦尔基里 Valkyrie VK M1 PRO / M2 / M3 / M5 PRO 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "keywords": "Valkyrie 瓦尔基里 VK M1 PRO M2 M3 M5 PRO 鼠标",
    "notes": "来源 myfinder（AGPL-3.0，仅取协议事实，标注实机验证）：374A:A301–A327，FF00:0001 或 FF06:0001，Feature 03 64B，03 22 50 00 02 4F 81 + 57 零；[6] 低 7 位为电量、bit7 为充电。本次按 VID 通配收录，具体 PID 待补。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      }
    ,
      {
        "vid": "374A",
        "pid": "A301",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A322",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "feature_len": 64,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "03 22 50 00 02 4F 81 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 7,
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 6,
        "nonzero": true,
        "mask": 128
      }
    }
  }
}"#;

/// D 类第三批（2026-12-04）：补齐批次 6 剩余的 A/B 证据等级协议。
/// 每条 `notes` 写明来源与许可；VXE 侧均未实机验证。
const COMMUNITY6_JSON: &str = r#"
{
  "corsair-bragi": {
    "schema_version": 1,
    "label": "海盗船 Corsair Virtuoso / Void v2 / HS80 Max / Dark Core（Bragi 协议）",
    "vendor": "海盗船 Corsair",
    "keywords": "Corsair 海盗船 Virtuoso Void HS80 Max Dark Core Bragi 耳机 鼠标",
    "notes": "来源 artnway（GPL-3.0，仅取协议事实）、HaloBattery（MIT）、myfinder（AGPL-3.0，仅取协议事实）与 battery-hub 2.1.4 table.js（2A03/2A0F/2A0C/2A05/2A12 为 OpenLinkHub devices.go 中 Void v2/HS80 MAX/Virtuoso MAX 的 Xbox/第二 ID；2A09 为 Void v2 有线，按 receiver target 08 应答；上游未逐一实机确认）：1B1C 系列，FFC5 / FF00 / FF42，64B GET 帧 02 <target> 02 <prop>；target 08 = 自身、09+ = 配对设备；prop 0F 电量 0..1000、prop 10 充电（1 充 / 2 非充）。通用条目只查自身（target 08）；myfinder @ 2194029 engine/providers/corsair.py 145/157/187/431 行确认 1B1C:0A73（HS80 RGB Wireless 第二接收器 ID，与 0A6B 同名）与 0A6B 属 BRAGI_BARE_PIDS：bare 64B 帧 02 <route> 02 <prop>，route 顺序 09→08，prop 0F 电量、prop 10 充电（1=充电，2=电池；其它不作状态）；native reader 处理 0A6B/0A73，其它 PID 仍走现有通用路径。采样 total_timeout_s 12.0；native 内部总预算上限 8.5s（上游约 4.7s 首应答 + 确认 + 充电）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A97",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A69",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A6B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A73",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A42",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A02",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A40",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A3E",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A3D",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A64",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A62",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A08",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B00",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BDC",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A3F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A41",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B81",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B80",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B7F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B7E",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BB2",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B65",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B5E",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B2E",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B66",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B4C",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B32",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BAB",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BC7",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B62",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B6E",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B07",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B10",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B11",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B23",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B12",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B26",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B37",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B02",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BB6",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD3",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BC3",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BDE",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B94",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BFB",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BA6",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BB5",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD6",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BF2",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BF1",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B08",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BF0",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B95",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B04",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BB8",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD8",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B98",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B22",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BDB",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD4",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A43",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A44",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A09",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A03",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A0F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A0C",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A05",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2A12",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF42",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 08 02 0F",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          1,
          0
        ],
        [
          2,
          2
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u16le",
        "min": 1,
        "max": 1000,
        "scale": 0.1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 12.0,
      "pick": "mode_nonzero"
    }
  },
  "incott-g23": {
    "schema_version": 1,
    "label": "因科特 Incott G23 / G24 / Zero 鼠标",
    "vendor": "因科特 Incott",
    "keywords": "Incott 因科特 G23 G24 Zero 鼠标",
    "notes": "来源 vigil-watt @ 3b63953 IncottPlugin.cs / docs/hardware/brands/incott.md（#127 真机帧）与 myfinder：093A:522C 的 FF05:0001（MI_02 Col02、33/33/9、产品 PIXART Wireless Gaming Mouse）分两步：Feature 09 先 8F 身份（回包 09 8F 01 02…），再 89 电量（在线 byte7==1，电量 byte2&0x7F），旧回显重读，不猜充电；有线 622C 不在读取范围。VXE 侧未实机验证（按上游真机帧实现）。",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "522C",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "622C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "09 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 5,
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "aula-hero68-air": {
    "schema_version": 1,
    "label": "狼蛛 AULA HERO 68 Air / 前行者 EWEADN X98 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 HERO 68 Air 前行者 EWEADN X98 Pro 键盘",
    "notes": "来源 LargeAkon 与 myfinder eweadn_x98_8k（仅取协议事实）：372E:106C，FF60:0061 20B report 09，先 82 01 查 UUID（HERO 68 Air 为 12 00 00 00 00 0A，前行者 EWEADN X98 Pro 为 14 00 00 00 00 03；其他 UUID 拒绝）再 87 00 查电量；[6] 电量、[7] 高 4 位充电、低 4 位已充满。分片需逐片 ACK，本条只做两步握手。X98 Pro 由 myfinder 用户实测（45/51/64/99%），VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "106C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "09 82 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 20,
      "in_len": 20,
      "read_matching": false,
      "steps": [
        {
          "action": "write",
          "payload_hex": "09 82 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 60,
          "expect": [],
          "in_len": null
        },
        {
          "action": "read",
          "payload_hex": "",
          "wait_ms": 0,
          "expect": [],
          "in_len": 20
        },
        {
          "action": "write",
          "payload_hex": "09 87 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 60,
          "expect": [],
          "in_len": null
        },
        {
          "action": "read",
          "payload_hex": "",
          "wait_ms": 0,
          "expect": [],
          "in_len": 20
        }
      ]
    },
    "response": {
      "min_length": 8,
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true,
        "mask": 240
      }
    }
  },
  "mchose-hub-wireless": {
    "schema_version": 1,
    "label": "迈从 MCHOSE HUB native 无线（13 4A 帧）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 HUB native 无线 鼠标",
    "notes": "来源 aliezzzz/mchose-battery（MIT）：3837 系列厂商 usage，13 4A 01 00… 20B 帧，Bbe 解析器（无线 base = 0）；[5] 电量、[6] 充电。与现有 mchose-kb 同族帧，本条覆盖 HUB native 的无线变体。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "out_len": 20,
      "in_len": 20,
      "read_matching": true
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          19
        ],
        [
          1,
          74
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16
      }
    }
  },
  "mchose-hub-wired": {
    "schema_version": 1,
    "label": "迈从 MCHOSE HUB native 有线（Feature 06 87）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 HUB native 有线 鼠标",
    "notes": "来源 aliezzzz/mchose-battery（MIT）：3837 系列厂商 usage，有线 Feature 06 87 00 00 01 00 02 00；Bbe 解析器（有线 base = 6）。应答偏移按 base 6 推算为 [11] 电量、[12] 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "06 87 00 00 01 00 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 13,
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "nonzero": true
      }
    }
  },
  "mchose-invert-generic": {
    "schema_version": 1,
    "label": "迈从 MCHOSE Feature 反码通用变体",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 Feature 反码 通用 鼠标",
    "notes": "来源 ai-periph-monitor：5253 / 3837，FF01 或 FF0B，Feature ≥21，RID 0x11（21B）/ 0x12（65B）+ 0xF9 + 全 0xFF；data = raw[2:] ^ 0xFF，data[0:2] 须等于本机 VID；data[9] 电量、data[10] 充电。按整包取反后下标 11 / 12 定位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "5253",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF0B",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "12 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 13,
      "transform": "invert",
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "nonzero": true
      }
    }
  },
  "darmoshark-telink": {
    "schema_version": 1,
    "label": "达摩鲨 Darmoshark M3 / M3S 鼠标（Telink）",
    "vendor": "达摩鲨 Darmoshark",
    "keywords": "Darmoshark 达摩鲨 M3 M3S Telink 鼠标",
    "notes": "来源 ai-periph-monitor、quiet-battery（PolyForm，仅取协议事实）与 myfinder（AGPL-3.0，仅取协议事实）：248A:FF30/FF31，usage 0x008C:0001，Feature 0x51 1001B，set_feature(0x51, opcode 3/6) → ACK 54 E4 02 → get_feature(0x51, 1001)；中断 IN 54 E3 的 frame[5] 为电量。应答偏移按 Feature 0x51 读 [5]。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF30",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FF31",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FF41",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FF43",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FF4B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x008C",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "51 0C 02",
      "out_len": 1001,
      "in_len": 1001
    },
    "response": {
      "min_length": 6,
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    }
  },
  "cherry-pixiu75": {
    "schema_version": 1,
    "label": "樱桃 CHERRY PIXIU75 键盘",
    "vendor": "樱桃 CHERRY",
    "keywords": "CHERRY 樱桃 PIXIU75 键盘",
    "notes": "来源 LargeAkon 与 vigil-watt（MIT）：046A:01E4（2.4G）/ 01E2（有线），FF1C:0092 64B 块协议 report 04，8 字节帧头（ID/令牌/块号/长度/偏移…）；电力块 0x1A 请求 04 00 00 1A 04 + 零，只有 WriteFile（中断 OUT）有回包、SetOutputReport 无应答；回包 [0]=04 [3]=1A [4]=04、payload[0]=[8] 电量 0..100、payload[1]=[9] bit0 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01E4",
        "wired_pid": "01E2"
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 00 00 1A 04",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [0, 4],
        [3, 26]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true,
        "mask": 1
      }
    }
  },
  "inphic-in9": {
    "schema_version": 1,
    "label": "英菲克 Inphic / 多彩 DELUX 鼠标",
    "vendor": "多彩 / 英菲克",
    "keywords": "Inphic 英菲克 IN9 鼠标 M800 Pro DELUX 多彩",
    "notes": "来源 vigil-watt（MIT，维护者真机抓包）与 battery-hub 2.1.4（table.js，OpenMouse / M800Control）：248A:5B2F 英菲克 IN9 / 多彩 DELUX M800 Pro 同协议（接收器与有线 5B2E/5B2F），FF00:0001，Feature report 0x0C 33B；请求 0C 01 20 00 <seq>（seq 每次递增），等待 50ms 读回；回包 [0]=0C [2]=20、[18] 电量 1..100、[19] 1 充电；充电时常报 100，保留充电前电量直到满电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "5B2E",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "5B2F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "0C 01 20 00 01",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 20,
      "markers": [
        [
          0,
          12
        ],
        [
          2,
          32
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "when_charging": 1
      }
    }
  },
  "feature-0x83-generic": {
    "schema_version": 1,
    "label": "0x83 特征报告通用帧（中颖 / 万灵 / 兰族 / 游狼 / 迈从贴牌）",
    "vendor": "0x83 通用",
    "keywords": "0x83 通用 中颖 万灵 兰族 游狼 迈从 贴牌 鼠标",
    "notes": "来源 LargeAkon：一次覆盖 258A 中颖 / 36A7 万灵 / 373E·37B0 兰族 / 33E4 游狼 / 2023·3837·5253 迈从，Feature 65B（含 report ID 0）00 00 00 02 02 00 83；0x83 在 [6]（或 [5]，report id 被剥时）→ 电量 = mark+2、充电 = mark+1。用 anchor 定位 0x83 再取其后两字节。battery-hub @ 3dbfdd4 src/main/hid/drivers/table.js 3487–3500（#629）与 CHANGELOG 3.0.0：Pwnage StormBreaker V2 / Max CF / Trinity CF / V3 / Vanta 的 dongle 与有线（3662:2001–200B）同用 G-Wolves 式 Feature 0 64B（0xFFFF 集合，usage 无），应答 A1（[5]/[6]=0x83，level=mark+2、charging=mark+1）或忙 A0（无 0x83，被拒后由默认 3 次采样重问）；有线 2005 实机抓包 73% 充电。anchor 与默认采样覆盖 A1/A0。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A863",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A864",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A872",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A873",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A874",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A875",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A878",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A879",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A882",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A869",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A856",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A860",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A861",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A859",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A881",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2001",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2002",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2003",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2004",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2005",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2006",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2007",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2008",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "200A",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "200B",
        "wired_pid": ""
      },
      {
        "vid": "2022",
        "pid": "2865",
        "wired_pid": ""
      },
      {
        "vid": "2022",
        "pid": "2869",
        "wired_pid": ""
      },
      {
        "vid": "2022",
        "pid": "2867",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F006",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F038",
        "wired_pid": ""
      },
      {
        "vid": "35AB",
        "pid": "0004",
        "wired_pid": ""
      },
      {
        "vid": "35AB",
        "pid": "0005",
        "wired_pid": ""
      },
      {
        "vid": "3842",
        "pid": "2402",
        "wired_pid": ""
      },
      {
        "vid": "3842",
        "pid": "2420",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A857",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A866",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A867",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A870",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A871",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A883",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 9,
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "anchor": {
          "pattern": "83",
          "offset": 2
        }
      },
      "charging": {
        "offset": 0,
        "nonzero": true,
        "anchor": {
          "pattern": "83",
          "offset": 1
        }
      }
    }
  }
}
"#;

/// 清单类别 C 里还没被现有协议覆盖的 A/B 级设备。
const COMMUNITY7_JSON: &str = r#"{
  "nintendo-switch-pro-passive": {
    "schema_version": 1,
    "label": "任天堂 Switch Pro 手柄",
    "vendor": "任天堂 Nintendo",
    "keywords": "Nintendo 任天堂 Switch Pro 手柄 无线",
    "notes": "来源：HeyOkay/HaloBattery（MIT）、wushuai0802/myfinder-device-battery（AGPL-3.0，仅取协议事实）；Linux hid-nintendo（GPL-2.0-or-later，仅核对字段）。057E:2009 的 0x30 输入报告：电量为 0–4 档，显示为 0/25/50/75/100%；bit 4 为充电。只监听已经启用的 0x30 报告，不主动切换手柄模式。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "057E",
        "pid": "2009",
        "wired_pid": ""
      }
    ,
      {
        "vid": "057E",
        "pid": "2006",
        "wired_pid": ""
      },
      {
        "vid": "057E",
        "pid": "2007",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 10,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 49,
      "markers": [
        [
          0,
          48
        ]
      ],
      "level": {
        "offset": 2,
        "mask": 224,
        "min": 0,
        "max": 128,
        "scale": 0.78125
      },
      "charging": {
        "offset": 2,
        "mask": 16,
        "nonzero": true
      }
    }
  },
  "betop-t9-passive": {
    "schema_version": 1,
    "label": "北通 T9 手柄",
    "vendor": "北通 BETOP",
    "keywords": "北通 BETOP T9 手柄 接收器",
    "notes": "来源：evren-oct/vigil-watt（MIT），按 BetopGame 2.6.2 协议记录的修订口径：20BC:5073 的 FF00/Col04，24 字节 report 04。电量来自 byte1 低三位，1..4 对应 50/80/100/100，0 档判未就绪/离线；byte23 的 0x10/0x50 排除断连/关机帧。纯监听，不向 T9 发查询，未确认充电位。另保留既有 20BC:5075 宙斯 2 映射（上游真机记录称 5075 与本通道无关/无响应，待确认）。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "20BC", "pid": "5073" },
      {
        "vid": "20BC",
        "pid": "5075",
        "wired_pid": ""
      }
    ],
    "match": { "usage_page": "0xFF00", "collection": 4 },
    "request": { "transport": "passive", "in_len": 24, "read_matching": true },
    "passive": { "stale_after_s": 30, "initial_wait_ms": 1500 },
    "response": { "min_length": 24, "markers": [[0, 4]], "level": { "offset": 1 } }
  },
  "hyperx-cloud-flight-16c4": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Flight 耳机（旧接收器）",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Flight 16C4",
    "notes": "来源：Sapd/HeadsetControl（GPL-3.0，仅取协议与校准数据）、ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅核对 HID 集合）。0951:16C4 电池供电时按电压估算，充电时只报状态。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "0951", "pid": "16C4" }],
    "match": { "usage_page": "0xFF53", "usage": "0x0303" },
    "request": { "transport": "write_read", "payload_hex": "21 FF 05", "out_len": 20, "in_len": 20, "read_matching": true },
    "response": { "min_length": 15, "markers": [[0, 33], [1, 255], [2, 5]], "level": { "offset": 3 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3, "min_interval_s": 60 }
  },
  "hyperx-cloud-flight-1723": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Flight 耳机（新接收器）",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Flight 1723",
    "notes": "来源：Sapd/HeadsetControl（GPL-3.0，仅取协议与校准数据）、ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅核对 HID 集合）。0951:1723 电池供电时按电压估算，充电时只报状态。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "0951", "pid": "1723" }],
    "match": { "usage_page": "0xFF90", "usage": "0x0303" },
    "request": { "transport": "write_read", "payload_hex": "21 FF 05", "out_len": 20, "in_len": 20, "read_matching": true },
    "response": { "min_length": 15, "markers": [[0, 33], [1, 255], [2, 5]], "level": { "offset": 3 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3, "min_interval_s": 60 }
  },
  "hyperx-cloud-flight-1749": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Flight PlayStation 版耳机",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Flight PS PlayStation 1749",
    "notes": "来源：franco314/hyperx-battery（MIT，Windows 实机报文验证电压字段）、Sapd/HeadsetControl（GPL-3.0，仅取同族电压估算规则，非本机型校准）。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "0951", "pid": "1749" }],
    "match": { "usage_page": "0xFF90", "usage": "0x0303", "interface": 3 },
    "request": { "transport": "write_read", "payload_hex": "21 FF 05", "out_len": 20, "in_len": 20, "read_matching": true },
    "response": { "min_length": 20, "markers": [[0, 33], [1, 255], [2, 5]], "level": { "offset": 3 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3, "min_interval_s": 60 }
  },
  "hyperx-cloud-flight-0e90": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Flight 耳机（HP 接收器）",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Flight HP 0E90",
    "notes": "来源：davidsantanaalves/HyperBatteryMonitor（MIT，查询帧与电压解码）、wushuai0802/myfinder-device-battery（AGPL-3.0，仅取协议事实与报文长度）；LennardKittner/HyperHeadset issue #30 由机主确认为 HP Cloud Flight 接收器。Sapd/HeadsetControl（GPL-3.0，仅取同族电压估算）。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "03F0", "pid": "0E90" }],
    "match": { "usage_page": "0xFF90", "usage": "0x0303" },
    "request": { "transport": "write_read", "payload_hex": "21 FF 05", "out_len": 20, "in_len": 20, "read_matching": true },
    "response": { "min_length": 15, "markers": [[0, 33], [1, 255], [2, 5]], "level": { "offset": 3 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3, "min_interval_s": 60 }
  },
  "hyperx-stinger-core": {
    "schema_version": 1,
    "label": "极度未知 HyperX Cloud Stinger Core Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud Stinger Core 7.1 耳机",
    "notes": "来源：davidsantanaalves/HyperBatteryMonitor（MIT，查询帧与电压状态解码）、esdedev/nogenuity issue #6（GPL-3.0，真机抓包与复测，108/108 新帧）、ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅取电压档位表）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "170B"
      },
      {
        "vid": "0951",
        "pid": "1713"
      },
      {
        "vid": "03F0",
        "pid": "0A93"
      },
      {
        "vid": "03F0",
        "pid": "0B93"
      },
      {
        "vid": "03F0",
        "pid": "0A8E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "FF 07 00 FD 04 0C F1 02 01 04 F0 0C",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          255
        ],
        [
          1,
          18
        ],
        [
          2,
          5
        ]
      ]
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "min_interval_s": 60
    }
  },
  "steelseries-aerox-wireless": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Aerox / Prime 无线鼠标",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Aerox Prime 鼠标 2.4G",
    "notes": "来源：ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅取协议事实），alloyctl/gort818 逆向记录交叉核对；仅 Aerox 3 接收器 1838 有上游实机命令确认，其余为 B 级同族实现。VXE 侧未实机验证。 vigil-watt 补 Aerox 3 gen1 1038:183A（同 aerox3-gen1 帧）。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1838",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1878",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1852",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "185C",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1860",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1858",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1874",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1840",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1848",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "183A",
        "wired_pid": ""
      }
    ],
    "match": { "usage_page": "0xFFC0", "interface": 3 },
    "request": { "transport": "write_read", "payload_hex": "00 D2", "out_len": 64, "in_len": 64, "read_matching": true },
    "response": { "min_length": 2, "any_markers": [[[0, 210]], [[0, 0], [1, 210]]], "level": { "offset": 1 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-nova3-wireless": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova 3P / 3X 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Nova 3P 3X 耳机 2.4G",
    "notes": "来源：Sapd/HeadsetControl（GPL-3.0，仅取协议事实）、ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅核对状态布局）。同 FFC0 接口的 Nova 7 等其他型号布局不同，未在本条展开。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "1038", "pid": "2269" }, { "vid": "1038", "pid": "226D" }],
    "match": { "usage_page": "0xFFC0", "interface": 3 },
    "request": { "transport": "write_read", "payload_hex": "00 B0", "out_len": 64, "in_len": 64, "read_matching": true },
    "response": { "min_length": 5, "any_markers": [[[0, 176]], [[1, 176]]], "level": { "offset": 3 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-gamebuds": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis GameBuds 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis GameBuds GameBuds X 耳机 2.4G 230A 2317",
    "notes": "来源：Sapd/HeadsetControl（GPL-3.0，仅取协议事实）、ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅核对状态布局）。只汇总盒外耳机的较低电量，不将盒内耳机报为 0%；Arctis GameBuds X（1038:2317）沿用同一 00 B0 / B0 布局（HaloBattery 同样解析）。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "1038", "pid": "230A" }, { "vid": "1038", "pid": "2317" }],
    "match": { "usage_page": "0xFFC0", "interface": 3 },
    "request": { "transport": "write_read", "payload_hex": "00 B0", "out_len": 64, "in_len": 64, "read_matching": true },
    "response": { "min_length": 7, "any_markers": [[[0, 176]], [[1, 176]]], "level": { "offset": 5 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-arctis9": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis 9 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis 9 耳机 1038 12C2 12C4",
    "notes": "来源：BrimDeck DeviceProtocols.cs Headsets（HeadsetControl / HaloBattery / myfinder，仅取协议事实）：1038:12C2/12C4，接口 0 厂商集合（usage page >=0xFF00）；请求载荷 00 20（写入补零到集合输出长度）；应答 AA 01 <pad> <raw> <charging>，raw 0x64..0x9A 线性映射 0..100%（越界截断到端点），[4]==1 充电；其他 AA/55 开头视为耳机未开（休眠）。VXE 侧未实机验证。",
    "known_ids": [
      { "vid": "1038", "pid": "12C2" },
      { "vid": "1038", "pid": "12C4" }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "ignore_usage_page": true,
      "interface": 0,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 20",
      "out_len": 2,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "any_markers": [[[0, 170]], [[0, 0], [1, 170]], [[0, 85]], [[0, 0], [1, 85]]],
      "level": { "offset": 3, "min": 0, "max": 100, "scale": 1 }
    },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-arctis-pro-wireless": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Pro Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Pro Wireless 耳机 1038 1290",
    "notes": "来源：BrimDeck Brands/SteelSeriesHeadsets.cs 与 DeviceProtocols.cs Headsets（HeadsetControl / HaloBattery / myfinder，仅取协议事实）：1038:1290，接口 0 厂商集合（usage page >=0xFF00），31 字节输出；先 41 AA 门控（应答首字节 04 耳机在 / 02 未开），再 40 AA 取档位（应答首字节 0..4，每档 25%，无充电状态）；两次应答不回显请求，应答首字节可能带前导 0 报告 ID。只发这两条读取命令，其余首字节忽略。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "1038", "pid": "1290" }],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "ignore_usage_page": true,
      "interface": 0,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "40 AA",
      "out_len": 31,
      "in_len": 32,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "status": { "offset": 0, "ok_values": [0, 1, 2, 3, 4] },
      "level": { "offset": 0, "min": 0, "max": 4, "scale": 25 },
      "charging": { "offset": null }
    },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-nova-elite": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova Elite 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Nova Elite 耳机 1038 2244",
    "notes": "来源：BrimDeck Brands/SteelSeriesHeadsets.cs 与 HaloBattery/Linux-Arctis-Manager（仅取协议事实）：1038:2244，FFC0:0001 接口 3，64 字节输出 01 B0；直答应答 01 B0：[6] 电量（1..=100，>100 拒绝）、[14] 电源状态（01 离线 / 02 充电 / 04 待机 / 08 在线）、[15]==02 充电（[14]==02 也视为充电）；电量 0 且带电源状态码视为未开（休眠），[14]==01 也视为休眠。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "1038", "pid": "2244" }],
    "match": {
      "usage_page": "0xFFC0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "01 B0",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 16,
      "any_markers": [[[0, 1], [1, 176]], [[0, 0], [1, 1], [2, 176]]],
      "level": { "offset": 6, "min": 0, "max": 100, "scale": 1 },
      "charging": { "offset": 15, "when_charging": 2 }
    },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "steelseries-nova-pro-omni": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis Nova Pro Omni 耳机",
    "vendor": "赛睿 SteelSeries",
    "keywords": "SteelSeries Arctis Nova Pro Omni 耳机 1038 2290",
    "notes": "来源：BrimDeck Brands/SteelSeriesHeadsets.cs 与 HaloBattery/HeadsetControl（仅取协议事实）：1038:2290，FFC0:0001 接口 3，64 字节输出 01 B0；直答应答 01 B0：[6] 电量（1..=100）、[15] 状态（01 离线 / 02 充电 / 08 电池）；[15]==02 充电。与现有 steelseries-nova-pro（06 B0，12E0/12E5）互不影响。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "1038", "pid": "2290" }],
    "match": {
      "usage_page": "0xFFC0",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "01 B0",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 16,
      "any_markers": [[[0, 1], [1, 176]], [[0, 0], [1, 1], [2, 176]]],
      "level": { "offset": 6, "min": 0, "max": 100, "scale": 1 },
      "charging": { "offset": 15, "when_charging": 2 }
    },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "zowie-dw": {
    "schema_version": 1,
    "label": "卓威 ZOWIE DW 无线鼠标",
    "vendor": "卓威 ZOWIE",
    "keywords": "ZOWIE U2-DW S2-DW 鼠标",
    "notes": "来源：IgnacioBarb/zowie-battery-tray（MIT）与 artnway/WirelessBatteryRings（GPL-3.0，仅取协议事实）。FF03 查询和 FF04 应答必须配套，只发 08 B4 15，不发送重启或解配命令；按鼠标 LED 电压阈值估算百分比。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "04A5", "pid": "800A" },
      {
        "vid": "04A5",
        "pid": "800D",
        "wired_pid": ""
      }
    ],
    "match": { "usage_page": "0xFF04" },
    "request": { "transport": "write_read", "payload_hex": "08 B4 15", "out_len": 16, "in_len": 16, "read_matching": true },
    "response": { "min_length": 5, "markers": [[0, 9], [4, 200]], "level": { "offset": 1 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1500, "total_timeout_s": 3 }
  },
  "gamesir-nova": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir Nova 2 / 2 Lite 手柄",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir Nova Lite Nova 2 手柄",
    "notes": "来源：ferloom/Wireless-Device-Battery-Monitor（GPL-3.0，仅取协议事实），上游 WWWyyy452/GamesirBatteryTray 与 AJAY0406/Gamesir-Nova-2-Lite-Battery-Detection（MIT）交叉核对。充电帧 0xFF 不猜百分比。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "3537", "pid": "1098" }, { "vid": "3537", "pid": "100F" }],
    "match": { "usage_page": "0xFF7A" },
    "request": { "transport": "write_read", "payload_hex": "00 01 01", "out_len": 65, "in_len": 65, "read_matching": true },
    "response": { "min_length": 20, "markers": [[1, 1]], "level": { "offset": 19 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "gamesir-g7-pro": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir G7 Pro / 旋风2 手柄",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir G7 Pro 旋风2 手柄",
    "notes": "来源：LargeAkon/WirelessBattery（MIT）、Xueluoa1/ai-periph-monitor（许可待确认，仅核对帧事实）。仅在 FFF0:0040 控制接口发送查询并读取 0x12 状态流，非充电字节位猜测。VXE 侧未实机验证。",
    "known_ids": [{ "vid": "3537", "pid": "10B9" }, { "vid": "3537", "pid": "100B" },
      {
        "vid": "3537",
        "pid": "101D",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "102A",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "1053",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "0575",
        "wired_pid": ""
      }
    ],
    "match": { "usage_page": "0xFFF0", "usage": "0x0040" },
    "request": { "transport": "write_read", "payload_hex": "0F F2 00", "out_len": 64, "in_len": 64, "read_matching": true },
    "response": { "min_length": 37, "markers": [[0, 18]], "level": { "offset": 36 } },
    "sampling": { "attempts": 1, "stable_count": 1, "request_timeout_ms": 1000, "total_timeout_s": 3 }
  },
  "mchose-glw-keyboard": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G87 / K87 / K99 键盘",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 GLW 3033 G75 V2 G87 V2 K87S K99 V3 键盘",
    "notes": "来源 vigil-watt mchose.md §2.4（G87 V2 真机 90/98/100% 与充电位三态）、HaloBattery protocols.md（K99 V3 真机 #458 与 M HUB 对照一致）、ferloom mchose_glw.rs、myfinder mchose_k99v3.py、BrimDeck ReferenceMchoseTests.cs 与 battery-hub #50：3837:3033 接收器不认 0x4D QHW（三条 65 字节通道全静默），电量走 M HUB 的 GLW/CZ 功能配置读。MI_01 的 0001:0000 65 字节集合（report ID 0x00）：请求 00 55 05 00 38 38 00 00 00 补零到 65B；回包 AA 05 00 <sum8> 38 00 00 00 + 56 字节数据，校验=byte[4..64] 累加和（含 report ID 前缀时 byte[5..65] 对 byte[4]），电量与充电同在数据[0x20]（原始偏移 41：bit7 充电、bit0-6 电量 1..100）。G75 V2 / G87 V2 / K99 V3 / K87S 共用此接收器且协议无型号回执，型号靠产品串或手选。VXE 侧未实机验证。HaloBattery 记录：休眠键盘被查询可能唤醒并向上报输入。",
    "known_ids": [{ "vid": "3837", "pid": "3033" }],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 05 00 38 38 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 65,
      "exact_length": 65,
      "markers": [
        [1, 170],
        [2, 5],
        [3, 0],
        [5, 56],
        [6, 0],
        [7, 0],
        [8, 0]
      ],
      "checksum": {
        "algo": "sum8",
        "start": 5,
        "end": 65,
        "target": 4,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "level": {
        "offset": 41,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 41,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4,
      "pick": "mode_nonzero"
    }
  },
  "mchose-qhw-0900-keyboard": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G87 / G98 / K87 系列键盘",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE G98 V3 K87 V3 0x0900 QHW 键盘",
    "notes": "来源 HaloBattery #618 / ferloom #273/#996 真机原帧：3837:1015 接收器的 FF80:0001 64 字节集合，只读 0x4D/0x0900 设备信息查询（禁止发送 AA55 握手，上游记录会让 1015 重枚举成 1017）。请求 4D 01 01 00 00 09 00 00 09 补零到 64B；回包 4D 01 01 LL 00 09 00 00 <payload> XOR，payload[0..1]=配对本体 VID 37 38 (0x3837 LE)、[2..3]=配对型号 PID LE（0x2023/0x2024=K87 V3，0x2025/0x2026=G98 V3），[10]=连接状态、[11]=充电 0/1、[12]=电量 1..100。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF80",
      "usage": "0x0001",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4D 01 01 00 00 09 00 00 09",
      "out_len": 64,
      "in_len": 64,
      "report_id": null
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          77
        ],
        [
          1,
          1
        ],
        [
          2,
          1
        ],
        [
          4,
          0
        ],
        [
          5,
          9
        ]
      ],
      "status": {
        "offset": 5,
        "ok_values": [
          9
        ]
      },
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  }
}"#;

/// 社区 8：2026-12 从 ferloom / battery-hub / Octans 等 stars 仓库按协议事实增补。
const COMMUNITY8_JSON: &str = r#"
{
  "compx-report8": {
    "schema_version": 1,
    "label": "多品牌 2.4G 鼠标（红龙 / 迈从 等）",
    "vendor": "CompX 公版",
    "keywords": "CompX Pulsar Xlite LAMZU Thorn Zaopin GravaStar Redragon M916 AJAZZ Lofree HATOR DAREU Corsair Sabre VGN ATK Dark Project Attack Shark Pwnage ENDORFY Teevo ARDOR",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 Linux hid-pulsar（GPL-2.0+）、S1berla/vxe-r1-pro-max-battery（MIT）、HaloBattery（MIT）、OpenMouse。接口 FF02:0002 17B：请求 08 04…49（0x55 减字节和），回包 status[1]=4、电量[6]、[7] 非零=充电，[8..9] 毫伏大端。只发只读查询；共用接收器 3554:FA09/FB40 不在此条。VXE 侧未实机验证。 35BB:D3FA/D3FB/D3FC/D3FD 为 HECATE 鼠标（kysona.cpp IsHecateMouse，Kysona 17B 同帧）。 myfinder 2.3.0 补 DAREU 匠盟扩展 260D:1135/1163/1238/1246/1258/1333（同 17B 帧）。 battery-hub 3.0 kysona.js 61–62 行：Pwnage Symm 3 dongle 3662:2012 / cable 3662:2011 同 CompX 17B 08 04…49，电量 [6]、充电 [7]（实机抓包 40%）；3662:2011 以 wired_pid 挂在 2012 条目。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB0A",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F553",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5BC",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F54F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F54D",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F509",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F510",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F50F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F527",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1279",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "3415",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB44",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB43",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F506",
        "wired_pid": ""
      },
      {
        "vid": "3770",
        "pid": "0300",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F54B",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1286",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F53E",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F539",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F567",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB16",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB14",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F55D",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB3F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB5C",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5E4",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3328",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB2A",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "0CEC",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3319",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11F4",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB23",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3901",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3904",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "0CF0",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1156",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1115",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1261",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5AC",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F53C",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F514",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1143",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "00A7",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B2A",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B34",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1272",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "0330",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F50B",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB4A",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB4B",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB52",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB54",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB58",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "102D",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1039",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A05",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A1A",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A2F",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A30",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A31",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A32",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "2012",
        "wired_pid": "2011"
      },
      {
        "vid": "3710",
        "pid": "5504",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00B0",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3308",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F520",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F548",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3608",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "4219",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5CA",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5CC",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D3FB",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D3FC",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D3FA",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D3FD",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F512",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0022",
        "wired_pid": ""
      },
      {
        "vid": "047D",
        "pid": "80D6",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "006A",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1062",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B28",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B35",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1257",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1118",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1112",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1334",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1108",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1219",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1227",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1288",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D011",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D013",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D017",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3907",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3906",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3930",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "0CEF",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3331",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "A202",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00AE",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "00A6",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00B1",
        "wired_pid": ""
      },
      {
        "vid": "3738",
        "pid": "00B2",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "400F",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11FE",
        "wired_pid": ""
      },
      {
        "vid": "14A5",
        "pid": "C018",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1026",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "2013",
        "wired_pid": ""
      },
      {
        "vid": "292B",
        "pid": "F112",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "0074",
        "wired_pid": ""
      },
      {
        "vid": "3299",
        "pid": "5406",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FD01",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FD13",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1017",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "104B",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1115",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "129D",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12CC",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "2619",
        "wired_pid": ""
      },
      {
        "vid": "33E4",
        "pid": "5618",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F511",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F515",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F522",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5BB",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F52D",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F549",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F575",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F576",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F59A",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5A9",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB5A",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB63",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "D019",
        "wired_pid": "D018"
      },
      {
        "vid": "260D",
        "pid": "1135",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1163",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1238",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1246",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1258",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1333",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-hub-yongjiaxin": {
    "schema_version": 1,
    "label": "VGN / 飞利浦 永嘉兴方案 2.4G 设备",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 Dragonfly F1 V2 F2 飞利浦 Philips Evnia 鼠标 耳机",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 BatteryHub 1.1.1 与 Philips 驱动。FF01:0010：请求 55 30…，回包 55 30 … [8] 电量、[9]=1 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A03",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A09",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A0A",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A14",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A16",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "2012",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0010",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 30 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          48
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "vgn-hub-ldms": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 / Falcon 3 8K 接收器鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 F1 V2 Extreme Falcon 3 Extreme 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 BatteryHub 1.1.1。FFA0:0002：请求 A0 02 25，回包 A0 02 25 [3] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A18",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A29",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A2A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "A0 02 25",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          160
        ],
        [
          1,
          2
        ],
        [
          2,
          37
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "vgn-hub-king": {
    "schema_version": 1,
    "label": "VGN 蜻蜓 King 接收器鼠标",
    "vendor": "VGN",
    "keywords": "VGN 蜻蜓 King Dragonfly King 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 BatteryHub 1.1.1。FF10:0010：请求 20 11 00 01 01 00 01 00 08，回包 [8]=08、[10] 电量；[9] bit1 为线缆态，当前不解析充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "10AD",
        "wired_pid": ""
      },
      {
        "vid": "9981",
        "pid": "7002",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF10",
      "usage": "0x0010",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "20 11 00 01 01 00 01 00 08",
      "out_len": 9,
      "in_len": 9,
      "read_matching": true
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          0,
          32
        ],
        [
          8,
          8
        ]
      ],
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "gamesir-ff7a": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir 手柄（FF7A 状态帧）",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir 盖世小鸡 Nova 2 Nova Vision Super Nova T3XS 手柄",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 GamesirBatteryTray（MIT）。FF7A:0001：请求 00 01 01，回包 [18] 低 7 位电量、bit7 充电；FF=充电中无电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "10BD",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10BE",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "1141",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "105A",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "1040",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF7A",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 01 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 19,
      "markers": [
        [
          0,
          1
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 18,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "gamesir-report12-f2": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir G7 Pro 8K 手柄",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir G7 Pro 8K 手柄",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 HaloBattery（MIT）与 GameSir Connect 表。FFF0:0040 report 12：请求 0F F2，回包 [36] 电量、[35] 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1035",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C5",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C6",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "1022",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "6700",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFF0",
      "usage": "0x0040",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0F F2 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 37,
      "markers": [
        [
          0,
          18
        ]
      ],
      "level": {
        "offset": 36,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 35,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "gamesir-report12-0b": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir G7 Pro 手柄（0F 0B 查询）",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir G7 Pro 手柄",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 HaloBattery（MIT）。FFF0:0040 report 12：请求 0F 0B，回包 [36] 电量、[35] 充电；10B9 已由旧协议认领。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "10B7",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C7",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C8",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C9",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10CA",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10CB",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10CC",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10CD",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10CE",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10FD",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10FE",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "6701",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFF0",
      "usage": "0x0040",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0F 0B 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 37,
      "markers": [
        [
          0,
          18
        ]
      ],
      "level": {
        "offset": 36,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 35,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "astro-gen4": {
    "schema_version": 1,
    "label": "ASTRO A50 Gen 3 / Gen 4 / A20 耳机",
    "vendor": "ASTRO",
    "keywords": "ASTRO A50 Gen 3 Gen 4 A20 耳机",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 HeadsetControl（GPL-3.0，实机验证 Gen4）与 BatteryHub 1.1.1 的 9886 清单。FF32:0074 report 02：请求 02 7C，回包 [3] 低 7 位电量、bit7 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "9886",
        "pid": "002C",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "002D",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "002A",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0015",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0014",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0018",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "001D",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0026",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0037",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0038",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0039",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0043",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0044",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0045",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF32",
      "usage": "0x0074",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 7C 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 2,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          2
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 3,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "cherry-mx30s": {
    "schema_version": 1,
    "label": "樱桃 CHERRY MX 3.0S / MX 8.3 / MX-LP 2.1 无线键盘",
    "vendor": "樱桃 CHERRY",
    "keywords": "CHERRY 樱桃 MX 3.0S MX 8.3 MX-LP 2.1 Xaga Pokemon 键盘",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 BatteryHub cherry.cpp（GPL-3.0，实机）与 BatteryWatch（MIT）。FF1C:0092 report 04：请求 04 72 00 1A 03 00 00 55（字节 3.. 之和），回包 [8] 电量、[9] 非零=USB 供电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "00EA",
        "wired_pid": "00E3"
      },
      {
        "vid": "046A",
        "pid": "01DA",
        "wired_pid": "01DB"
      },
      {
        "vid": "046A",
        "pid": "01CF",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01C3",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01B7",
        "wired_pid": "01B2"
      },
      {
        "vid": "046A",
        "pid": "01F9",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01E8",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "00EC",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "00E5",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01C2",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01AC",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01CE",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "0305",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01F1",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 72 00 1A 03 00 00 55",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          4
        ],
        [
          3,
          26
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "aula-sc580se": {
    "schema_version": 1,
    "label": "狼蛛 AULA SC580 / SC580X 鼠标",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 SC580SE SC580 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 AULA 官方驱动与用户实测（issue #1124）。FF00:0001 Feature 0C 33B：set 0C 01 20 00 01，回包 [8..12]=M057、[18] 电量、[19] 0 电池 / 1 充电 / 2 满电、[21] 非零在线。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "248D",
        "pid": "5B5F",
        "wired_pid": "5B5E"
      },
      {
        "vid": "088D",
        "pid": "062E",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "61AF",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "feature_len": 33,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "0C 01 20 00 01",
      "out_len": 33,
      "in_len": 33
    },
    "response": {
      "min_length": 22,
      "markers": [
        [
          0,
          12
        ],
        [
          2,
          32
        ],
        [
          3,
          0
        ],
        [
          8,
          77
        ],
        [
          9,
          48
        ],
        [
          10,
          53
        ],
        [
          11,
          55
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "aula-x5": {
    "schema_version": 1,
    "label": "狼蛛 AULA 多型号鼠标（X5 / M9 / GT 等）",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 38A6 L9 SC800 Max SC880 X5 L5 X6 X7 X9 V3 V5 V9 SC900 V2 GT330B GT340B M9 Pro GT310 G508 G298 SI-A01 SI-A05 SI-A15 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 AULA Web Hub 与用户实测（issue #194）。FFA8:0002：请求 0B 81，回包 [3]=0、[17] 充电、[18] 电量、[19] 满电。VXE 侧未实机验证。 扩充 BrimDeck Aula.cs AulaMice.Models（38A6 系列鼠标，线材+共享接收器）：接收器 28F9/28E9/2EE4/2F04/2F1A，型号线材见模型目录；共享接收器不凭 PID 唯一断言型号。",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F1A",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F7",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE0",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28E9",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28E7",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28FF",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F20",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28E8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F08",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F10",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F0C",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F0A",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F0E",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F14",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F18",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EF8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EFA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EF2",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EEE",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EFC",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EFE",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EF4",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EF6",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EEC",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F12",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EF0",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F16",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE2",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE4",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE6",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EEA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F00",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F04",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F02",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F06",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28EA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F1C",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F22",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA8",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0B 81",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 19,
      "markers": [
        [
          0,
          10
        ],
        [
          1,
          129
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 17,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-link-km": {
    "schema_version": 1,
    "label": "渴创 Keychron Link-KM / JZ 接收器鼠标",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron 渴创 Link-KM M6 8K JZ 京东京造 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 HaloBattery（MIT）与 Keychron Launcher 抓包。FFC1:0001：请求 B3 06，回包 B4 06，[20] 低 7 位电量、bit7 充电。VXE 侧未实机验证。 myfinder / OpenMouse da38edb5 补 3434:D060 Keychron M6（仅 Output 路径）。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D026",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "D107",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "D108",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D029",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D05A",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D09D",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D062",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D024",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D027",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D049",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D05B",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D060",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC1",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ],
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "raptoo-7b-passive": {
    "schema_version": 1,
    "label": "雷柏 Rapoo 一代 VT / MT 接收器鼠标",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo 雷柏 VT9 Air MT760 VT9 PRO 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 Rapoo 官方软件抓包与实机（VT9 PRO / MT760）。FF00:0002 被动 7B report：BB B0 … [5] 1 电池 / 2 充电、[6] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "185A",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1200",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1870",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1214",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1601",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1233",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "4433",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1244",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 7
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          187
        ],
        [
          1,
          176
        ]
      ],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}
"#;

/// 社区 9：2026-12 新品牌/手柄补充（FIFINE、微星、联想 M6X、Jabra、Steam/SHIELD/Luna）。
const COMMUNITY9_JSON: &str = r#"{
  "fifine-ht6": {
    "schema_version": 1,
    "label": "FIFINE HT6 无线耳机",
    "vendor": "FIFINE",
    "keywords": "FIFINE HT6 耳机",
    "notes": "来源 battery-hub（MIT）与 HeadsetControl（GPL-3.0，仅取事实，PR #628 实机）：FF90:0001，请求 55 65 01，回包 55 65 [2] 电量、[3] 2 放电 / 3 充电 / 4 满电；与 MCHOSE X9 同帧。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3142",
        "pid": "00C3",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          101
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "msi-versa-300": {
    "schema_version": 1,
    "label": "微星 MSI VERSA 300 Elite 无线鼠标",
    "vendor": "微星 MSI",
    "keywords": "MSI 微星 VERSA 300 Elite Wireless 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 MSI Center 模块与原 C++ BatteryHub。interface 1，FF0D:00B0：请求 00 0F 20，回包 [15] 低 7 位电量、bit7 充电；0% 且未充电视为休眠。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "9E22",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF0D",
      "usage": "0x00B0",
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 0F 20",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 16,
      "markers": [
        [
          1,
          15
        ],
        [
          2,
          32
        ]
      ],
      "level": {
        "offset": 15,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 15,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "msi-clutch-gm31": {
    "schema_version": 1,
    "label": "微星 MSI Clutch GM31 轻量无线鼠标",
    "vendor": "微星 MSI",
    "keywords": "MSI 微星 Clutch GM31 Lightweight Wireless 鼠标",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 MSI Center 与原 C++ BatteryHub（GM31 实机）。interface 1，FF00:0001：请求 00 0F 20，回包 [15] 低 7 位电量、bit7 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "0D3C",
        "wired_pid": "0D3B"
      }
    ,
      {
        "vid": "0DB0",
        "pid": "0D4B",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "0D4C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 0F 20",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 16,
      "markers": [
        [
          1,
          15
        ],
        [
          2,
          32
        ]
      ],
      "level": {
        "offset": 15,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 15,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "lenovo-legion-m6x": {
    "schema_version": 1,
    "label": "联想拯救者 Legion M6X S / SE / L 无线鼠标",
    "vendor": "联想 拯救者",
    "keywords": "Lenovo 联想 拯救者 Legion M6X S SE L 鼠标",
    "notes": "来源 Octans（GPL-3.0，仅取协议事实）。UP 0x0001:0x0000，33B Output GET_INFO 0x10：请求 00 10，回包 10 00 … [12] 充电 / [13] 电量 / [14] 在线=1；另有 C0 变体未纳入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61DE",
        "wired_pid": "61DD"
      },
      {
        "vid": "17EF",
        "pid": "61DB",
        "wired_pid": "61DA"
      },
      {
        "vid": "17EF",
        "pid": "62DE",
        "wired_pid": "62DD"
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 10",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 32,
      "markers": [
        [
          0,
          16
        ],
        [
          1,
          0
        ]
      ],
      "status": {
        "offset": 14,
        "ok_values": [
          1
        ]
      },
      "level": {
        "offset": 13,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "lenovo-legion-m6x-pro": {
    "schema_version": 1,
    "label": "联想拯救者 Legion M6X Pro 无线鼠标",
    "vendor": "联想 拯救者",
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 鼠标",
    "notes": "来源 Octans（GPL-3.0，仅取协议事实）。FF00:0001 Feature 0C 33B：请求 0C 01 20，回包 [18] 电量、[19] 状态（2 视为满电）、[21] 非零在线。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61B7",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "61B8",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "feature_len": 33,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "0C 01 20",
      "out_len": 33,
      "in_len": 33
    },
    "response": {
      "min_length": 22,
      "markers": [
        [
          0,
          12
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 19,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "lenovo-legion-m6x-pro-8k": {
    "schema_version": 1,
    "label": "联想拯救者 Legion M6X Pro 8K 无线鼠标",
    "vendor": "联想 拯救者",
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 8K 鼠标",
    "notes": "来源 Octans（GPL-3.0，仅取协议事实）。FF1C:0092 report 04：请求 04 20 00 1A 06（字节 3.. 和=0x20），回包 [8] 电量、[9] 状态 0/1/2。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61E0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 20 00 1A 06",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          4
        ],
        [
          3,
          26
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "lenovo-voip-headset": {
    "schema_version": 1,
    "label": "联想 Lenovo 无线 VoIP 耳机",
    "vendor": "联想",
    "keywords": "Lenovo 联想 Wireless VoIP Headset 耳机",
    "notes": "来源 Octans（GPL-3.0，仅取协议事实）。Feature 61B：请求 24 01，回包 27 01，[2]=0 在线、[7] 电量；无充电位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "A07D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "24 01",
      "out_len": 61,
      "in_len": 61
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          39
        ],
        [
          1,
          1
        ]
      ],
      "status": {
        "offset": 2,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 7,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "jabra-link-390": {
    "schema_version": 1,
    "label": "Jabra Link 390 / Evolve 无线耳机",
    "vendor": "Jabra",
    "keywords": "Jabra 捷波朗 Link 390 Evolve 耳机",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 HeadsetControl（GPL-3.0，Link 390 + Evolve3 实机）与原 C++ BatteryHub。FF00:0005 report 05：请求 05 04 00 00 46 12 02，回包 05 00 04 00 … [5]=12 [6]=02，[7] flags（bit0 充电）、[8] 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B0E",
        "pid": "2E50",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2E51",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2E56",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2E57",
        "wired_pid": ""
      }
    ,
      {
        "vid": "0B0E",
        "pid": "24C7",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "24C8",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "24C9",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "24CA",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "24E9",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0005",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "05 04 00 00 46 12 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          5
        ],
        [
          1,
          0
        ],
        [
          2,
          4
        ],
        [
          3,
          0
        ],
        [
          5,
          18
        ],
        [
          6,
          2
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true,
        "mask": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "steam-controller-2015": {
    "schema_version": 1,
    "label": "Steam Controller（2015 接收器）",
    "vendor": "Steam",
    "keywords": "Steam Controller 2015 手柄 接收器",
    "notes": "来源 battery-hub（MIT）与 SDL/hid-steam。FF00 被动：01 00 04 … [14] 电量；01 00 03 01 为断开。只监听，不写设备。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "28DE",
        "pid": "1142",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          1
        ],
        [
          1,
          0
        ],
        [
          2,
          4
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "steam-controller-2026": {
    "schema_version": 1,
    "label": "Steam Controller（2026 Puck）",
    "vendor": "Steam",
    "keywords": "Steam Controller 2026 Puck Proteus Nereid 手柄",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实）与 SDL_hidapi_steam_triton（zlib）：FF00 被动 report 43：[1] 1 放电 / 2 充电 / 4 完成，[2] 电量。只监听，不发送震动等命令。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "28DE",
        "pid": "1302",
        "wired_pid": ""
      },
      {
        "vid": "28DE",
        "pid": "1303",
        "wired_pid": ""
      },
      {
        "vid": "28DE",
        "pid": "1304",
        "wired_pid": ""
      },
      {
        "vid": "28DE",
        "pid": "1305",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          67
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 1,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 5,
      "pick": "last"
    }
  },
  "nvidia-shield-controller": {
    "schema_version": 1,
    "label": "NVIDIA SHIELD 手柄",
    "vendor": "NVIDIA",
    "keywords": "NVIDIA SHIELD 手柄 Controller",
    "notes": "来源 battery-hub 2.1.4（controllers.js，MIT，Linux hid-nvidia-shield.c / SDL）与 SDL_hidapi_shield。UP 0x0001:0x0005：请求 04 07 <seq>，回包 03 07，[5] 档位 0–5 ×20%；0955:7214 回包长度 >14 时取 [14] 电量（1..100）；充电另发 04 3A <seq>，回包 03 3A，[3] 非零为充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0955",
        "pid": "7210",
        "wired_pid": ""
      },
      {
        "vid": "0955",
        "pid": "7214",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 07 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 6,
      "markers": [
        [
          0,
          3
        ],
        [
          1,
          7
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 5,
        "scale": 20,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "amazon-luna-controller": {
    "schema_version": 1,
    "label": "Amazon Luna 手柄（蓝牙）",
    "vendor": "Amazon",
    "keywords": "Amazon Luna 手柄 Controller 蓝牙",
    "notes": "来源 battery-hub（MIT）与 SDL_hidapi_luna。UP 0x0001:0x0005 被动 report 04：[1] 0–255 线性映射到 0–100%。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0171",
        "pid": "0419",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0005",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 2,
      "markers": [
        [
          0,
          4
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 1,
        "max": 255,
        "scale": 0.39215686274509803,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}"#;

/// 社区 10：JBL Quantum HIDV1（连接检查 + 电量两次 Feature 读）。
const COMMUNITY10_JSON: &str = r#"{
  "jbl-quantum-hidv1": {
    "schema_version": 1,
    "label": "JBL Quantum 800 / 810 / 610 / 360 耳机",
    "vendor": "JBL",
    "keywords": "JBL Quantum 800 810 610 360 Wireless 耳机",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实），上游 BatteryHub jbl.cpp（来自 QuantumENGINE）。interface 5 上两次 Feature 读：68 连接（[1]=1），49 电量（[1] %）。不假定 usage page；关机时接收器仍在，先查连接。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "203E",
        "wired_pid": ""
      },
      {
        "vid": "0ECB",
        "pid": "205C",
        "wired_pid": ""
      },
      {
        "vid": "0ECB",
        "pid": "2069",
        "wired_pid": ""
      },
      {
        "vid": "0ECB",
        "pid": "2115",
        "wired_pid": ""
      }
    ,
      {
        "vid": "0ECB",
        "pid": "203C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "interface": 5,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "steps": [
        {
          "action": "get_feature",
          "payload_hex": "68",
          "wait_ms": 0,
          "expect": [
            [
              0,
              104
            ],
            [
              1,
              1
            ]
          ]
        },
        {
          "action": "get_feature",
          "payload_hex": "49",
          "wait_ms": 0,
          "expect": [
            [
              0,
              73
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 2,
      "markers": [
        [
          0,
          73
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "frame": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 800,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "jbl-quantum-350": {
    "schema_version": 1,
    "label": "JBL Quantum 350 无线耳机",
    "vendor": "JBL",
    "keywords": "JBL Quantum 350 Wireless 耳机",
    "notes": "来源 ferloom（GPL-3.0，仅取协议事实）。interface 3、UP 0x0001：Feature 68 连接、49 电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "206B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": null,
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "steps": [
        {
          "action": "get_feature",
          "payload_hex": "68",
          "wait_ms": 0,
          "expect": [
            [
              0,
              104
            ],
            [
              1,
              1
            ]
          ]
        },
        {
          "action": "get_feature",
          "payload_hex": "49",
          "wait_ms": 0,
          "expect": [
            [
              0,
              73
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 2,
      "markers": [
        [
          0,
          73
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "frame": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 800,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "zen65-wobhub": {
    "schema_version": 1,
    "label": "WOB Zen65 RGB 键盘（WOBHub / PMO）",
    "vendor": "WOB",
    "keywords": "WOB Zen65 RGB WOBHub PMO Aurora80 键盘",
    "notes": "来源 Octans 与 Wedgu（pmohub.cn / WOBHub 协议事实）：36B0:3025，FF60:0061，33/65B，AA 30 00 00 18 → 回包 AA 30 00 00 xx 55 LL CC，[8] 电量、[9] 充电；独占精确 PID，优先于 SONiX/VIA 通配。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3025",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 30 00 00 18",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 10,
      "markers": [
        [0, 170],
        [1, 48],
        [7, 85]
      ],
      "status": {
        "offset": 7,
        "ok_values": [85]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "xiberia-k03s": {
    "schema_version": 1,
    "label": "西伯利亚 XIBERIA K03S Wireless 7.1 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "keywords": "XIBERIA 西伯利亚 K03S Wireless 7.1 耳机",
    "notes": "来源 krisgfx9 / Wedgu 与 myfinder xiberia_k03s_c001（#1226/#4269/#4124）：36F9:C001，FF90:0001，输入/输出 64B，55 65 01；回包 55 65 LL SS…，状态 02 放电 / 03 与 00 充电（保留电量）/ 04 满电 100 充电 / 1A 休眠；产品串白名单 XIBERIA K03S Wireless 7.1、K02S PRO、K05S、XIBERIA S21 Wireless 7.1。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "C001",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 64,
      "markers": [
        [0, 85],
        [1, 101]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging_any": [0, 3, 4]
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  }
}"#;

/// 社区 11：阶段 3 新协议（自定义读取器 + JSON 可表达的 ATK Mercury / Scyrox Ultra / Press Play / Sinowealth）。
const COMMUNITY11_JSON: &str = r#"{
  "nuphy-io": {
    "schema_version": 1,
    "label": "NuPhy IO 键盘（WH80 / Air V3 / Halo Lite / Node / EVO75s 等）",
    "vendor": "NuPhy",
    "keywords": "NuPhy WH80 Air75 V3 Air65 V3 Air100 V3 Halo75/96/65 Lite Halo75/96 V2 Node75 Node100 Kick75 EVO75s 键盘 19F5",
    "notes": "来源 krisgfx9 docs/nuphy.md（NuPhyIO SDK）、battery-hub 与 wushuai0802 nuphy_io（MyFinder #1489/#1512/#3131）：19F5 有线/接收器 0001:0000 无编号 64B；有线先 GetMode 55 04 取 mode*64+32 偏移（失败回退 0x20），再 GetFunc 55 05 读 8 位电量；WH80 2.4G 接收器 19F5:8F01 读 GetFunc 55 05 len 0x36 offset 0x40 → 回包 byte40 电量（krisgfx9 nuphy.cpp 实机），无充电位。蓝牙 324A 走系统蓝牙电量通道。U1 接收器 19F5:2620 上的 Air V3（Air65 / Air75 V3）拒绝 NuPhy IO 电量读（回 AA 04/05 FF、无数据），不提供电量（battery-hub PR #450 / issue #448 真机，Air65 V3 用户日志一致）。VXE 侧未实机验证。 补 BrimDeck NuPhy.cs KnownNames（非 WH80 的 FuncWay：先 0x60、再 0x20；VXE 侧 55 04 取模式后仍以 0x60/0x20 兜底）：1026/1027 Kick75、1028–102A Air75 V3、102B/1040/1042 Air65 V3、102C Halo75 Lite、102D/1039/103F Air100 V3、102E Halo96 Lite、102F Halo65 Lite、1030–1035 Node75、1036/1037/1038/103A–103C Node100、1043 Halo75 V2、1044 Halo96 V2、6139 WH80；8F0B 归 RK G-COME（rk-gcome），GravaStar V75 Ultra 亦另属。",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "1037",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "2620",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F01",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F17",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A011",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1026",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1027",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1028",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1029",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102A",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102B",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102C",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102D",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102E",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102F",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1030",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1031",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1032",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1033",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1034",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1035",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1036",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1038",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1039",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "103A",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "103B",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "103C",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "103F",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1040",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1042",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1043",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1044",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "6139",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "finalmouse-xpanel": {
    "schema_version": 1,
    "label": "Finalmouse UltralightX / Starlight X 鼠标",
    "vendor": "Finalmouse",
    "keywords": "Finalmouse UltralightX Starlight X xpanel 361D",
    "notes": "来源 krisgfx9/ferloom finalmouse（xpanel 网页驱动 / OpenMouse / FinalmousePollingRateSwitcher）：361D:0100（输出 04/输入 05，首读 21）、0300/0301（输出 01/输入 02，首读 57）；FF00 写 80|cmd 后推送状态流：5 电压 mV、38 电量+电压、37 充电、36 链路。仅只读。电压→百分比按 xpanel 校准曲线。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "361D",
        "pid": "0100",
        "wired_pid": ""
      },
      {
        "vid": "361D",
        "pid": "0300",
        "wired_pid": ""
      },
      {
        "vid": "361D",
        "pid": "0301",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 4,
      "markers": [],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-qmk": {
    "schema_version": 1,
    "label": "渴创 Keychron / Lemokey 无线键盘（QMK raw HID 2.4G 接收器）",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron Lemokey D030 D031 QMK raw HID B2 A4 键盘",
    "notes": "来源 ferloom keychron（C++ BatteryHub keychron.cpp + ldkv/qmk_firmware#1）：接收器 3434:D030/D031、362D:D030 的 FF60:0061 无编号 32B；B2 查槽位（vid 3434/362D，connected），A4 读电量 [1] %、[2..4] mV、[4] 1 充电/2 满电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D030",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D031",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "D030",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A80",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A81",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A82",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A83",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A84",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "0A85",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 5,
      "markers": [],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rog-strix-go": {
    "schema_version": 1,
    "label": "华硕 ROG Strix Go 2.4 / Electro Punk 耳机",
    "vendor": "华硕 ROG",
    "keywords": "ROG Strix Go 2.4 Electro Punk 18D6 194F 耳机",
    "notes": "来源 ferloom rog_strix_go（Armoury Crate USB 抓包实测）：0B05:18D6 / 0B05:194F，iface 3 FF00:0001 feature FF 64B；SET FF 08 00 FD 04 12 F1 03 52 01 → GET，LN<0x12 为接收器旧拷贝（未连接/休眠）；[8]=1 在线、[10] 1..4 充电、[11..12] 电压 mV LE；按 Armoury Crate 档位（放电 3670/3760/3930，充电 3970/4060/4110）换算，并保持单向（放电只降、充电只升）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18D6",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "194F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 23,
      "markers": [
        [
          0,
          255
        ],
        [
          3,
          254
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u16le",
        "min": 1,
        "max": 5000,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "logitech-g735": {
    "schema_version": 1,
    "label": "罗技 Logitech G735 耳机",
    "vendor": "罗技 Logitech",
    "keywords": "Logitech 罗技 G735 Centurion 0AD8 耳机",
    "notes": "来源 ferloom/krisgfx9 logitech_g735（G HUB USB 抓包实测 + HeadsetControl Centurion 解析）：046D:0AD8，FF03:0001，F2 271B；16B 头 + HID++ 消息（idx, fn<<4|0x0B）；根 idx0 getFeature 0x0104 取电量特性索引，function 0 返回 [level][next][state]，state 1/2 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0AD8",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF03",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 271,
      "markers": [
        [
          0,
          242
        ]
      ],
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "logitech-g435-0adf": {
    "schema_version": 1,
    "label": "罗技 Logitech G435 耳机（046D:0ADF）",
    "vendor": "罗技 Logitech",
    "keywords": "Logitech 罗技 G435 LIGHTSPEED 0ADF 耳机",
    "notes": "来源 krisgfx9 logitech_g435_0adf（portyporty/g435-battery-percentage 抓包）：046D:0ADF，FF00:0001 无编号 64B（caps 65）；CRC-16/XMODEM 帧，PA 命令走 OTA GET_BATTERY 取电压 mV（2500..4500），按 Li-Po 曲线换算百分比；只发会话与只读查询，结束发 85 02 关闭会话。旧 0ACB 接收器与 Jieli 4C4A:4155 未纳入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0ADF",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "bloody-esignal": {
    "schema_version": 1,
    "label": "血手幽灵 Bloody E-Signal 无线鼠标（R72 / R73 / R76 / R77）",
    "vendor": "血手幽灵 Bloody",
    "keywords": "Bloody 血手幽灵 R72 R73 R76 R77 E-Signal 1956 鼠标",
    "notes": "来源 krisgfx9 bloody_protocol.h / ferloom bloody（battery-hub bloody.js，R72 Ultra 1956:3031 实机验证）：FF02:0001 9B Feature 发 00 80 00..7F 与 00 80 FF..80，触发 FF01:0001 输入串（报告 06）：06 56 PP CB（PP 1..100，FF 无链路/休眠；CB=1 且 PP<100 充电）；06 58 底座、06 55 BB 结束。仅这两条只读请求。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3031",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3064",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3088",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "2088",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3065",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3066",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3067",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3068",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3046",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3047",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3050",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3051",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3078",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3079",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3080",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3081",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3117",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3118",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3154",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3082",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3083",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3084",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3085",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3115",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3116",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3139",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "2149",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "2150",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "1149",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "1150",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3165",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3172",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "scyrox-v12m": {
    "schema_version": 1,
    "label": "赛洛斯 Scyrox V12M 鼠标（395A:0006）",
    "vendor": "赛洛斯 Scyrox",
    "keywords": "Scyrox 赛洛斯 V12M 395A:0006 S-Center 2.0 鼠标",
    "notes": "来源 krisgfx9 scyrox.cpp（S-Center 2.0 网页驱动 / mousedock / BrimDeck）：395A:0006，FF00:0002 64B；输出 08 01 … 09 读配置流，跳过轴帧与错误帧，活动配置帧 [4]==[5]、[7] 1..5、[62]!=1，[20] 电量；[3]==0 结束。无充电字段。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "0006",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 64,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          1
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "areson-25a7": {
    "schema_version": 1,
    "label": "红龙 Redragon / Xtrfy / Fantech 鼠标",
    "vendor": "Areson / Redragon",
    "keywords": "Areson Redragon 红龙 M913 M915 Xtrfy M4 AQIRYS 25A7 鼠标",
    "notes": "来源 krisgfx9 docs/areson.md（Redragon 官方软件抓包实测 25A7:FA07）：iface 1 的 FF02:0002 Feature 17B 发 08 04 … 49（整帧和 0x55），同设备 FF01:0000 17B 输入回 09 04 00 .. .. 02 LL CC（LL 0..10 ×10%，CC 非零充电，整帧和 0x55）；FA99 另有百分比布局。FA7B/FA7C 口径不同，未纳入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "FA07",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA08",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA4A",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA59",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA3F",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA99",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA0C",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA0F",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA0A",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA34",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA48",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA49",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA55",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 17,
      "markers": [],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 10,
        "scale": 10,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "compx-feature-17b": {
    "schema_version": 1,
    "label": "多品牌 2.4G 鼠标（VGN / 黑爵 / Fantech）",
    "vendor": "CompX 公版",
    "keywords": "iRocks M31R DAREU EM901X 达尔优 Sharkoon 旋刚 SGM50W 14A5 260D 鼠标",
    "notes": "来源 ferloom dareu_em901x / krisgfx9 dareu.cpp（官方驱动 GetPower 抓包 + 实机）：iface 1 FF02:0002 Feature 17B 发 08 04 … 49，FF01:0000 17B 输入回 09 04 00 .. .. .. LL CC，LL 为百分比（1..100），CC 非零充电；EM901X 口径要求 [0]=09 且 [2]=0，其它允许 08/09 且 [6]>=1、[7]<=1。iRocks M31R 14A5:C009、DAREU 260D:1074/1090、Sharkoon 260D:1125。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "14A5",
        "pid": "C009",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1074",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1090",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1125",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1084",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1097",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA7B",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA7C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 17,
      "markers": [],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "atk-holtek": {
    "schema_version": 1,
    "label": "艾泰克 ATK Holtek 无线接收器 / MADLIONS MAD G 鼠标",
    "vendor": "艾泰克 ATK",
    "keywords": "ATK Holtek 8K Nano MADLIONS MAD G X1 373B:1178 10F0 10F1 1178 鼠标 IQUNIX Q101 3869 6CBE 7D68 鼠标",
    "notes": "来源 wushuai0802 atk_holtek（官方 ATK HUB / battery-hub atk-holtek.js，#168）与 ferloom mad_g：FF10:0001，9B Feature 00 82 00…，FF10 输入回 82 … [8] 低 7 位 1..100、bit7 充电、[9] 链路（0 休眠）；全零回显拒绝。373B:100F/100D/1010（MAD G）、10D8（X1）、10F0/10F1/1178。VXE 侧未实机验证。 同帧补 BrimDeck Iqunix.cs Q101 鼠标：3869:6CBE 有线 / 7D68 接收器，FF10:0001，9B Feature 00 82 00… → 输入 82 … [8] 低 7 位电量、bit7 充电（[9]=1 鼠标连接）。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "100F",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "100D",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1010",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "10D8",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "10F0",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "10F1",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1178",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "112D",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "0133",
        "wired_pid": ""
      },
      {
        "vid": "3869",
        "pid": "6CBE",
        "wired_pid": ""
      },
      {
        "vid": "3869",
        "pid": "7D68",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF10",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          130
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 8,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "pmo-rdr-keyboard": {
    "schema_version": 1,
    "label": "WOB / PMO RDR 2.4G 键盘（Aurora 80 / P75 / Wave75 / PMO 80）",
    "vendor": "WOB / PMO",
    "keywords": "PMO Aurora 80 P75 Wave75 PMO 80 RDR 36B0 键盘 WOB",
    "notes": "来源 wushuai0802 pmo_keyboard（PMOHub 网页驱动 RDR 协议 + #1288/#1289 实机 33B 抓包）与 krisgfx9：36B0:3002 共享接收器与 3004/302B/3009/3012 有线，FF60:0061，33B 或 65B，无编号 0；AA <cmd> <off16> <len> … [7]=55；START 10（失败重试一次，失败补 STOP）→ 3002 先查 DEVICEINFO 12（kb_type 101/102/103/151 或回显 AA BB 36 B0 + PID）→ BATTERY 30（[8] 1..100、[9] 只校验 0/1，不能作为充电标志：#1330 实测无线未插线 [9]=0x01、krisgfx9 实测充电中 Wave75 [9]=0x00，充电状态保持未知）→ 始终 STOP 11。VXE 侧未实机验证。 36B0:2003/2018（PMO Moon75 / MR HUB）同 FF60:0061 33/65B，0x10 只读/0x30 取 24B 电量（myfinder）。",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3002",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3004",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "302B",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3009",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3012",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "2003",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "2018",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "turtle-beach-stealth700": {
    "schema_version": 1,
    "label": "乌龟海岸 Turtle Beach Stealth 700 系列耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "keywords": "Turtle Beach 乌龟海岸 Stealth 700 Gen 3 700X 700PC 10F5 耳机",
    "notes": "来源 krisgfx9 turtlebeach.cpp（HaloBattery providers/turtlebeach.py + PaulRichez 逆向）：10F5:2251/2262 发射器、2253 有线，iface 3 FF13:0001 输出 62B 报告 06，输入报告 07 取 GetInputReport；RACE 05 5A 02 00 42 99 启用 CoAP，再 05 5A 0A 00 02 99 40 01 00 01 B3 GSI，拼接 payload 解析 JSON \"GSI\" 的 \"240\" 百分比。无充电字段。VXE 侧未实机验证。 2267（700X）/226B（700P）为同协议设备请求补充。",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "2251",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2262",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2253",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2267",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "226B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "atk-mercury": {
    "schema_version": 1,
    "label": "艾泰克 ATK Mercury I / M1 耳机",
    "vendor": "艾泰克 ATK",
    "keywords": "ATK Mercury M1 耳机 373B:107C",
    "notes": "来源 Joule PR #79（固件/抓包）+ ferloom atk_mercury：373B:107C iface 0 FF22:0001，64B Feature 邮箱；AA 01 → 固件 0007；AA 03 读 0x0100FE94 指针须为 0x0100FE5C；AA 03 读 0x0100FE78 容量 LE ≤100。仅三条只读查询。VXE 侧未实机验证。 兼容 krisgfx9 的 Mercury M1 固件变体（仅校验 AA 01 00 00 头，后续指针仍严格校验）。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "107C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF22",
      "usage": "0x0001",
      "interface": 0,
      "feature_len": 64,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "access": "zero",
      "read_matching": true,
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "AA 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 300
        },
        {
          "action": "get_feature",
          "payload_hex": "AA",
          "in_len": 64,
          "expect": [
            [
              0,
              170
            ],
            [
              1,
              1
            ],
            [
              2,
              0
            ],
            [
              3,
              0
            ]
          ]
        },
        {
          "action": "set_feature",
          "payload_hex": "AA 03 00 01 04 01 00 FE 94 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 300
        },
        {
          "action": "get_feature",
          "payload_hex": "AA",
          "in_len": 64,
          "expect": [
            [
              0,
              170
            ],
            [
              1,
              3
            ],
            [
              2,
              4
            ],
            [
              3,
              92
            ],
            [
              4,
              254
            ],
            [
              5,
              0
            ],
            [
              6,
              1
            ]
          ]
        },
        {
          "action": "set_feature",
          "payload_hex": "AA 03 00 01 04 01 00 FE 78 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 300
        },
        {
          "action": "get_feature",
          "payload_hex": "AA",
          "in_len": 64,
          "expect": [
            [
              0,
              170
            ],
            [
              1,
              3
            ],
            [
              2,
              4
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          170
        ],
        [
          1,
          3
        ],
        [
          2,
          4
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u16le",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "scyrox-v12m-ultra": {
    "schema_version": 1,
    "label": "赛洛斯 Scyrox V12M Ultra 鼠标（395A:000A）",
    "vendor": "赛洛斯 Scyrox",
    "keywords": "Scyrox 赛洛斯 V12M Ultra 395A:000A S-Center 鼠标",
    "notes": "来源 ferloom scyrox（网页驱动 S-Center 抓包，#1045 实机）：395A:000A，FF00:0002 64B；输出报告 08 2E … 末字节为前 63 字节累加和（0x36）；回包 08 0E … [4] 电量 0..100、[5]==1 充电；休眠只回 0x2A 被 markers 过滤。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "000A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 2E",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 63,
        "target": 63,
        "endian": "little",
        "out": "raw",
        "zero_target": true
      }
    },
    "response": {
      "min_length": 64,
      "exact_length": 64,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          14
        ]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 600,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "pressplay-icarus": {
    "schema_version": 1,
    "label": "Press Play ICARUS V2 Nearlink 鼠标",
    "vendor": "Press Play",
    "keywords": "Press Play ICARUS V2 Nearlink 7768:6434 鼠标",
    "notes": "来源 krisgfx9 pressplay_icarus.cpp / ferloom pressplay：7768:6434，FFB2:0001，64B 报告 06；请求 06 05 补零，回包 06 05 26 … [13] 电量 0..100。AJAZZ 159NL P 需要额外启动序列，未纳入。VXE 侧未实机验证。 写方式按上游为 HidD_SetOutputReport（先开读句柄再发送）。",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6434",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFB2",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 05",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true,
      "write_mode": "set_output_report"
    },
    "response": {
      "min_length": 14,
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          5
        ],
        [
          2,
          38
        ]
      ],
      "level": {
        "offset": 13,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 500,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "sinowealth-258a-002f": {
    "schema_version": 1,
    "label": "红龙 Redragon / HATOR 无线鼠标",
    "vendor": "Areson / Redragon",
    "keywords": "Redragon 红龙 M602-KS M690 PRO M910-KS M811 258A:002F Sinowealth 鼠标",
    "notes": "来源 ferloom sinowealth（BatteryTray / OpenMouse M690 Pro 笔记 / krisgfx9 sinowealth_receiver）：258A:002F iface 1 FF00:0001，8B Feature 报告 05；05 80 查链路（[2]==1 已连接，否则休眠），05 90 → 05 90 11 LL 电量 0..100；无充电位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "002F",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "002E",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "009A",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "617E",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "618B",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "6166",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "0320",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 1,
      "feature_len": 8,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "access": "zero",
      "read_matching": true,
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "05 80 00 00 00 00 00 00",
          "wait_ms": 100
        },
        {
          "action": "get_feature",
          "payload_hex": "05",
          "in_len": 8,
          "expect": [
            [
              0,
              5
            ],
            [
              1,
              128
            ],
            [
              2,
              1
            ]
          ]
        },
        {
          "action": "set_feature",
          "payload_hex": "05 90 00 00 00 00 00 00",
          "wait_ms": 100
        },
        {
          "action": "get_feature",
          "payload_hex": "05",
          "in_len": 8,
          "expect": [
            [
              0,
              5
            ],
            [
              1,
              144
            ],
            [
              2,
              17
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          5
        ],
        [
          1,
          144
        ],
        [
          2,
          17
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 500,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "akko-s9-ultra": {
    "schema_version": 1,
    "label": "艾酷 Akko Verge S9 Ultra 耳机",
    "vendor": "艾酷 Akko",
    "keywords": "Akko 艾酷 Verge S9 Ultra 36EB:1087 耳机",
    "notes": "来源 HaloBattery AkkoS9Provider / #505 USBPcap 抓包：36EB:1087 接收器 report 2 64B（000C:0001 或 008C:0001），先发 02 10 01 查链路（[4]=1 在线），再发 02 12 01 查电量（[4] 1..100）；帧尾 [62..64] 为自研 CRC-16（右移 + 0x8005、init 0xFFFF）大端（链路 4B 43、电量 71 12）；无充电位。有线 36EB:0087 只作充电信号（回复非百分比），本 profile 不解析。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36EB",
        "pid": "1087",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": "0x0001",
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "vgn-zhouting-pro": {
    "schema_version": 1,
    "label": "VGN 周听 Pro / OMNISOUND 耳机（372E:10BB）",
    "vendor": "VGN",
    "keywords": "VGN 周听 Pro 昼 ZHOU OMNISOUND 372E:10BB 耳机",
    "notes": "来源 krisgfx9 / Octans / wushuai vgn_zhou（V HUB 4.0.8）：372E:10BB，000C:0001 control 集合，Output 报告 55 负载 65 01（64B，HidD_SetOutputReport），Input 3..64B 回 55 65 <level>；拒绝请求回声（55 65 01 00…）与 0%；无充电位。VXE 侧未实机验证。 回包兼容无编号 65 <level>；profile_interface_ok 门控 out=64B、in=3..64B。",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "10BB",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x000C",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "write_mode": "set_output_report",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          101
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 800,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "skn-qinglong": {
    "schema_version": 1,
    "label": "SKN 青龙 4.0 / 青龙 Ultra-Link 8K 键盘",
    "vendor": "SKN",
    "keywords": "SKN 青龙 Qinglong 4.0 Ultra-Link 8K 362D:D028 键盘",
    "notes": "来源 wushuai keychron（#2833 用户实机验证）+ hurttttr：362D:D028，FFC1:0001 64B，Output B3 06 → 回包 B4 06，[20] 低 7 位 1..100 电量、bit7 充电；krisgfx9 另列 SONiX FF60:0061 20 01 33B（未实机，无充电），本 profile 取有实机证据的 FFC1 分支。VXE 侧未实机验证。 解析同时支持 B4 06 电量帧与 B6 E2 状态帧（[3]链路/[4]充电/[5]电量）；门控 64/64B。 myfinder 2.3.0 补 362D:FF09 RIDLAG Owl X 8K（同 FFC1 B3 06 / B6 E2 帧）。",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D028",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF09",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC1",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ],
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "bytech-20b-keyboard": {
    "schema_version": 1,
    "label": "Bytech / RK / 凌豹 K98 Pro 2.4G 键盘（258A:0150 等）",
    "vendor": "Bytech / Royal Kludge",
    "keywords": "Bytech 916 8815 凌豹 K98 Pro RK KZZI 258A:0150 0233 379A 2.4G 键盘",
    "notes": "来源 Octans VAR_KB_MCHOSE_BY（RK_V4.6 反汇编）+ wushuai vgn_beiying：FF02:0002 报告 0x13 20B，请求 13 4A 01 … 5E（前 19 字节和）；回包报告 0x13：[1]=4A [2]=01 [3]=00，[5] 电量 1..100，[6] flags 高四位==1 充电（低四位 1 = 满）；258A:0150 的 1khub 可省略帧尾校验、充电未知由 flags 推断。VXE 侧未实机验证。 解析按上游校验 [1..4]=4A 01 00、数据长度 2..14、20B 回包校验和（尾字节 0 允许）、电量 1..100、flags 高四位==1 充电；门控 20/20B。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0150",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "0233",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "A002",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "A006",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "A009",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "0148",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "01E4",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "out_len": 20,
      "in_len": 20,
      "read_matching": true
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          1,
          74
        ],
        [
          2,
          1
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ikf-linkcodec": {
    "schema_version": 1,
    "label": "iKF LinkCodec 无线耳机（V11 Pro 2.0 / Turbo 等）",
    "vendor": "iKF",
    "keywords": "iKF V11 Pro 2.0 Turbo LinkCodec 38B1:3412 3419 341A 耳机",
    "notes": "来源 wushuai ikf_headset（iKF Hub 网页驱动）：38B1:3412/3419/341A，FF00:0001，Output 报告 02 / Input 报告 03 各 64B；单次只读 get_battery（FA 0C，应用帧 FF 00 02 FA 0C AA，传输 55 80 00 06 00…），解析属性 12 左/右耳 1..100；无充电位；不打开 FF02:0002。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "3412",
        "wired_pid": ""
      },
      {
        "vid": "38B1",
        "pid": "3419",
        "wired_pid": ""
      },
      {
        "vid": "38B1",
        "pid": "341A",
        "wired_pid": ""
      },
      {
        "vid": "38B1",
        "pid": "3411",
        "wired_pid": ""
      },
      {
        "vid": "38B1",
        "pid": "3418",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "bytech-wired": {
    "schema_version": 1,
    "label": "Royal Kludge / VGN 有线 520B Feature 键盘（RK987 / R65 等）",
    "vendor": "Bytech / Royal Kludge",
    "keywords": "RK987 RK R65 RK987 R65 M87 V98Pro V3 V87 V2 有线 520B 键盘",
    "notes": "来源 Octans family_request（RK V4.6 反汇编）：258A:005B RK987、014A R65、01A2 M87（有线）、024E/027E V98Pro V3（有线）、026A V87 V2（有线）；FF00:0001 Feature 519..520B，SET 09/06 87 00 00 01 00 02 → 25ms GET，回包 87 00 00 … [7] 电量 1..100、[8] flags（高/低四位非零充电，0xEC 位拒绝）；仅只读，不含 010C（官方标 ShowPower=0，发 520B 会闪 RGB）。VXE 侧未实机验证。 采集页可能为 FF00:0001 / FF02:0000·0001·0002，按 519..520B Feature 长度门控。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "00FD",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "005B",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "014A",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "01A2",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "024E",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "027E",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "026A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rainy75-v2": {
    "schema_version": 1,
    "label": "WOB Rainy75 V2 / Rainy98 键盘",
    "vendor": "WOB",
    "keywords": "WOB WOBKEY Rainy75 V2 Rainy98 36B0:3071 3075 3091 3098 键盘",
    "notes": "来源 ferloom rainy75v2（WOBHub 2.0.13 + #1126 玩家对照键盘屏幕实测）与 wushuai rainyrt；Rainy98（36B0:3091 接收器 / 3098 线材）按 BrimDeck WobRainy.cs 同属 BE 0xBE..0xED 协议、FF60:0061 257B：36B0:3071 接收器 / 3075 有线 / 3091 / 3098，只读被动监听每约 5s 推送的 BE BB <len> <percent> <state> … ED（len 06/0A/0E），state 0 放电 / 1 满 / 2 充电；不向设备写入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3071",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3075",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3091",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3098",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 257
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          190
        ],
        [
          1,
          187
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 8,
      "pick": "last"
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 7000
    }
  },
  "wlmouse-gen1-4k": {
    "schema_version": 1,
    "label": "万灵竞记 WLmouse Beast X 4K（Gen.1）鼠标",
    "vendor": "万灵竞记 WLmouse",
    "keywords": "WLmouse 万灵 Beast X 4K Gen.1 A887 A888 36A7 鼠标",
    "notes": "来源 ferloom wlmouse（HaloBattery / mouse-battery-tray）：36A7:A887 接收器 / A888 有线，FF1C:0092 64B 报告 04，命令 1A，CRC-16/MODBUS（0xA001、init 0xFFFF）覆盖 [3..32) 小端存于 [1..3)（请求 04 6B AF 1A … 已实机核对）；回包 [8] 电量 1..100、[9]==1 USB 充电；有线回 00 00 校验位也接受。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A887",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A888",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "read_matching": true,
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "mchose-g7-max": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G7 Max 鼠标",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE 迈从 G7 Max 鼠标 41E4 1001 1003 1204",
    "notes": "来源 myfinder（BrimDeck MchoseG7Max.cs）：41E4:1001/1003/1204，FF00:0001 Feature Report 0x03 64B；请求 03 22 50 00 02 4F 81 + 零（[1]=sum[2..] 0x22），等 100ms GetFeature 03；回包 03 50 00 0B 02/00 01 <byte6>，[6]&0x7F 电量 1..100、bit7 充电、0 休眠；与 eweadn-s9pro 的 seq=0（03 20）不同。VXE 侧未实机验证。",
    "known_ids": [
      {"vid": "41E4", "pid": "1001", "wired_pid": ""},
      {"vid": "41E4", "pid": "1003", "wired_pid": ""},
      {"vid": "41E4", "pid": "1204", "wired_pid": ""}
    ],
    "match": {"usage_page": "0xFF00", "usage": "0x0001", "require_pid_hit": false},
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "03 22 50 00 02 4F 81",
      "out_len": 64,
      "in_len": 64,
      "report_id": 3
    },
    "response": {
      "min_length": 7,
      "markers": [[0, 3], [1, 80], [2, 0], [3, 11], [5, 1]],
      "any_markers": [[[4, 2]], [[4, 0]]],
      "level": {"offset": 6, "encoding": "u8", "min": 1, "max": 100, "scale": 1, "add": 0, "mask": 127},
      "charging": {"offset": 6, "nonzero": true, "mask": 128}
    },
    "sampling": {"attempts": 3, "stable_count": 2, "request_timeout_ms": 1200, "total_timeout_s": 4.5, "pick": "mode_nonzero"}
  },
  "yjx-mouse-f0": {
    "schema_version": 1,
    "label": "YJX Protocol C 鼠标（Report 0xF0）",
    "vendor": "YJX / AJAZZ",
    "keywords": "YJX AJAZZ AJ139 Protocol C 鼠标 A8A4 A8A5 A8A7 A8A9",
    "notes": "来源 BrimDeck AjazzDevices.cs 与 myfinder（#4109/#4018/#4060）：FF01:0010 Report 0xF0 双向 64B；Output F0 30 01 + 零；回包 F0 30 target [2]（0/1 有效，0x02 为键盘拒绝）、[8] 电量 1..100、[9] 充电 0/1（&0xFE 必须为 0）；拒绝回显。A8A4:2255/A8A7/A8A9 2213/2214/2218/2222/2224 直接命中；A8A5:2255 需非 EWEADN/非 MCHOSE G7/非 ML MX301_2.4G 且描述符为 64B。VXE 侧未实机验证。",
    "known_ids": [
      {"vid": "A8A4", "pid": "2255", "wired_pid": ""},
      {"vid": "A8A5", "pid": "2255", "wired_pid": ""},
      {"vid": "A8A7", "pid": "2213", "wired_pid": ""},
      {"vid": "A8A7", "pid": "2214", "wired_pid": ""},
      {"vid": "A8A7", "pid": "2218", "wired_pid": ""},
      {"vid": "A8A7", "pid": "2222", "wired_pid": ""},
      {"vid": "A8A7", "pid": "2224", "wired_pid": ""},
      {"vid": "A8A9", "pid": "2213", "wired_pid": ""},
      {"vid": "A8A9", "pid": "2214", "wired_pid": ""},
      {"vid": "A8A9", "pid": "2218", "wired_pid": ""},
      {"vid": "A8A9", "pid": "2222", "wired_pid": ""},
      {"vid": "A8A9", "pid": "2224", "wired_pid": ""}
    ],
    "match": {"usage_page": "0xFF01", "usage": "0x0010", "require_pid_hit": false},
    "request": {"transport": "write_read", "payload_hex": "F0 30 01", "out_len": 64, "in_len": 64, "read_matching": true},
    "response": {
      "min_length": 10,
      "markers": [[0, 240], [1, 48]],
      "level": {"offset": 8, "encoding": "u8", "min": 1, "max": 100, "scale": 1, "add": 0},
      "charging": {"offset": 9, "when_charging": 1}
    },
    "sampling": {"attempts": 3, "stable_count": 2, "request_timeout_ms": 1200, "total_timeout_s": 4.5, "pick": "mode_nonzero"}
  }
}"#;

const COMMUNITY12_JSON: &str = r#"{
  "fractal-scape": {
    "schema_version": 1,
    "label": "Fractal Design Scape 耳机",
    "vendor": "Fractal Design",
    "keywords": "Fractal Design Scape 耳机 36BC",
    "notes": "来源 ferloom fractal（scapectl / TaskbarVitals）与 battery-hub 2.1.4：36BC:0001 FF00:0001，64B report 02；请求 02 F1 21，回包 02 F1 21 00 … [15] 电量 %（1..100）、[19]=1 表示已连接、[23]=1 充电；关机无回包。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "36BC",
        "pid": "0001",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 F1 21",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 20,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          241
        ],
        [
          2,
          33
        ],
        [
          3,
          0
        ],
        [
          19,
          1
        ]
      ],
      "level": {
        "offset": 15,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 23,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "waizowl-ogm": {
    "schema_version": 1,
    "label": "WAIZOWL OGM 鼠标",
    "vendor": "WAIZOWL",
    "keywords": "WAIZOWL OGM PRO V2 8K 0727 0728 07A0 0723 0725 鼠标",
    "notes": "来源 ferloom waizowl_ogm（Owlnest 网页驱动 / USBPcap）：1915:0728/0727/0723/0725 接收器、07A0 有线，FF0A:0001 64B 无编号载荷（65B 含 report 0）；请求 41 00 81 01（有线 01 00 81 01）+ 校验 (0xA1 - sum(bytes1..63)) 存 [64]；回包 41/01 00 8C 01 00 [5]充电 [6]电量 1..100。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0723",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0725",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0727",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0728",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "07A0",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "07A3",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0805",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0801",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "073A",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "073E",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0809",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "080C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0810",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "074E",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0724",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "3301",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "E52E",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "072D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF0A",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "raigor-mouse": {
    "schema_version": 1,
    "label": "Fantech Raigor 鼠标（1EA7 接收器）",
    "vendor": "Fantech",
    "keywords": "Fantech Raigor III 1EA7 0066 0064 32C2:0064 鼠标",
    "notes": "来源 ferloom raigor / TaskbarVitals（t20-battery PROTOCOL.md）：1EA7:0066/0064 与 32C2:0064 接收器，FFB5:0001 8B 报文；请求 B5 05 00…；回包 B5 05 94 04 … [6] 电量（0x40=在线未知、0=离线），或推送 B5 67 … [7] 电量。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1EA7",
        "pid": "0066",
        "wired_pid": ""
      },
      {
        "vid": "1EA7",
        "pid": "0064",
        "wired_pid": ""
      },
      {
        "vid": "32C2",
        "pid": "0064",
        "wired_pid": ""
      },
      {
        "vid": "32C2",
        "pid": "0018",
        "wired_pid": ""
      },
      {
        "vid": "32C2",
        "pid": "0012",
        "wired_pid": ""
      },
      {
        "vid": "32C2",
        "pid": "0025",
        "wired_pid": ""
      },
      {
        "vid": "32C2",
        "pid": "FF00",
        "wired_pid": ""
      },
      {
        "vid": "1EA7",
        "pid": "0169",
        "wired_pid": ""
      },
      {
        "vid": "1EA7",
        "pid": "0067",
        "wired_pid": ""
      },
      {
        "vid": "1EA7",
        "pid": "0002",
        "wired_pid": ""
      },
      {
        "vid": "276D",
        "pid": "1101",
        "wired_pid": ""
      },
      {
        "vid": "276D",
        "pid": "3507",
        "wired_pid": ""
      },
      {
        "vid": "276D",
        "pid": "2068",
        "wired_pid": ""
      },
      {
        "vid": "276D",
        "pid": "1902",
        "wired_pid": ""
      },
      {
        "vid": "276D",
        "pid": "3501",
        "wired_pid": ""
      },
      {
        "vid": "09DA",
        "pid": "0025",
        "wired_pid": ""
      },
      {
        "vid": "2B89",
        "pid": "0043",
        "wired_pid": ""
      },
      {
        "vid": "2B89",
        "pid": "6209",
        "wired_pid": ""
      },
      {
        "vid": "2B89",
        "pid": "0912",
        "wired_pid": ""
      },
      {
        "vid": "2B89",
        "pid": "6206",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "6341",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "6241",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0066",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "0326",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "0343",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3005",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "6242",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "C124",
        "wired_pid": ""
      },
      {
        "vid": "056E",
        "pid": "10AD",
        "wired_pid": ""
      },
      {
        "vid": "056E",
        "pid": "01C8",
        "wired_pid": ""
      },
      {
        "vid": "3285",
        "pid": "0F04",
        "wired_pid": ""
      },
      {
        "vid": "3938",
        "pid": "1283",
        "wired_pid": ""
      },
      {
        "vid": "3044",
        "pid": "EAC6",
        "wired_pid": ""
      },
      {
        "vid": "2717",
        "pid": "5023",
        "wired_pid": ""
      },
      {
        "vid": "339B",
        "pid": "4702",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFB5",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "havit-dexp-ff0f": {
    "schema_version": 1,
    "label": "Havit / DEXP / 英菲克 Inphic 鼠标",
    "vendor": "Havit / DEXP",
    "keywords": "Havit Houyi M4 Pro X DEXP GS Flare 32C2 0027 鼠标",
    "notes": "来源 ferloom havit_houyi（Houyi 驱动，M4 Pro X 实测）与 krisgfx9 dexp（32C2:0027 同帧）：FF0F:0001 16B 输出 report 0E（0E 20 00…）→ 32B 输入 0E 20 … [8] bit7 充电/低7位电量，[9] bit7 在线。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "32C2",
        "pid": "0027",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF0F",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "elan-000a-passive": {
    "schema_version": 1,
    "label": "EWEADN X23 Pro / Solakaka SM809 Pro 鼠标",
    "vendor": "EWEADN / Solakaka",
    "keywords": "EWEADN X23 Pro Solakaka SM809 Pro ELAN 04F3 026F 026E 鼠标",
    "notes": "来源 ferloom eweadn_x23（X23 实机）与 krisgfx9 solakaka（026E 有线/026F 接收器实测）：04F3:026F / 026E，interface 1 集合 000A:0000 32B 被动推送 report 04；X23 布局 04 01 02 02 LL，Solakaka 布局 04 LL 01 01 PP CC。本读取器同时识别两种帧，不写设备，最多等 2.5s。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "04F3",
        "pid": "026F",
        "wired_pid": ""
      },
      {
        "vid": "04F3",
        "pid": "026E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x000A",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "dareu-togran": {
    "schema_version": 1,
    "label": "DAREU Togran 2.4G 键盘 / 鼠标（260D Feature 0/0A）",
    "vendor": "达尔优 DAREU",
    "keywords": "DAREU 达尔优 EK75 Pro EK75 EK87 PRO A104 A98 A98 RT A87 PRO COOL 98 FK98 A75 PRO A104 PRO 8K V2 FLEX 87 Z82 Z82 PRO CM610 PRO A980 PRO A980 PRO MAX A950 AIR 260D 键盘 鼠标",
    "notes": "来源 ferloom dareu（DAREU 网页驱动 / TaskbarVitals；A980 Pro 按 C++ BatteryHub）：260D:0042 接收器 / 0046 有线 EK75 Pro、1131 接收器 / 1148 有线 A980 Pro，000C:0001 Feature 65B report 0A；先 slot 0 查 06 00 A0 配对槽位（[7] 数量、[8..] present/pid BE），再每槽查 04 07 80 电量（[7]==1 充电、[8] 电量、[9] 满值 0=100），回包 [1] 低半字节==2 表示应答。仅只读。VXE 侧未实机验证。 补 BrimDeck Dareu.cs Models/Receivers：260D:0037/0042/0112/0211/1131 为接收器（slot1），其余 Models PID 为线材（0078 A75 PRO 线材走另一套固件，仅经 0112 接收器）；Tg 固件 Feature report 0、Hs 固件 report 0x0A，均按 65B 尝试；新增 1082 CM610 PRO、1129/1150/1151 A980 PRO MAX、1130/1166 A980 PRO、1147/1169 A950 AIR 及键盘型号。",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0042",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0046",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1131",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1148",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0030",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0037",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0043",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0045",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0051",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0056",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0060",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0070",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0101",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0112",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0136",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0161",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0178",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0206",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0210",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0211",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1082",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1129",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1130",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1147",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1150",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1151",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1166",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1169",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x000C",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-nape": {
    "schema_version": 1,
    "label": "Keychron Nape Pro 轨迹球 / Q6 Ultra 8K 键盘",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron Nape Pro Q6 Ultra 8K 3434 0440 1260 轨迹球 键盘",
    "notes": "来源 ferloom keychron_nape（nape_pro / NapeBar / BatteryHub keychron.cpp）：3434:0440 有线（D026 接收器链路另行识别），FF60:0061 无编号 32B；B2 查槽位 pid 4004 linked，A7 31 查电量 回包 A7 31 LL CC；有线恒为充电。仅只读。VXE 侧未实机验证。 3434:1260 Q6 Ultra 8K 同 A7 31 帧（krisgfx9 keychron.cpp/Halo）；有线 1260 按回报充电位。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0440",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "1260",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-cloud2-kingston": {
    "schema_version": 1,
    "label": "HyperX Cloud II Wireless（Kingston 版）耳机",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Cloud II Wireless 0951 1718 Cloud Flight S 16EA 16EB 0B92 耳机",
    "notes": "来源 ferloom hyperx_cloud2（HeadsetControl hyperx_cloud_2_wireless_kingston.hpp；Flight S 按 C++ BatteryHub）与 battery-hub 2.1.4 table.js（0951:0B92 仅出现在 HyperHeadset 列表，上游未实机确认）：0951:1718 Cloud II Wireless 与 16EA/16EB/0B92 Cloud Flight S，62B 输出 06 00 02 … BB cmd（02 电量 / 03 充电）；输入 0B … BB cmd，电量 [7]、充电 [4]==1。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "1718",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "16EA",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "16EB",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "0B92",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "poly-bt600": {
    "schema_version": 1,
    "label": "Poly / Plantronics BT600 适配器耳机",
    "vendor": "Poly",
    "keywords": "Poly Plantronics BT600 Voyager 8200 UC 047F 02EE 02F7 耳机",
    "notes": "来源 ferloom poly（BatteryHub plantronics.cpp / HaloBattery 实测 / HeadsetControl）：047F:02EE/02F7 适配器，FFA2:0003 report 07 64B；先 06 01 attach nudge，再向地址 00/20 hello，应答 08 后 GET 组 0A 项 1A，回包 03 0A 1A [11]level [12]count [13]charging，百分比 level*100/(count-1)。仅只读。VXE 侧未实机验证。 krisgfx9 plantronics 另收录 047F:02E6 同帧。",
    "known_ids": [
      {
        "vid": "047F",
        "pid": "02EE",
        "wired_pid": ""
      },
      {
        "vid": "047F",
        "pid": "02F7",
        "wired_pid": ""
      },
      {
        "vid": "047F",
        "pid": "02E6",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA2",
      "usage": "0x0003",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "xiaomi-mouse2": {
    "schema_version": 1,
    "label": "小米 Xiaomi Gaming Mouse 2 鼠标",
    "vendor": "小米 Xiaomi",
    "keywords": "Xiaomi 小米 Gaming Mouse 2 游戏鼠标 2717 5111 5110",
    "notes": "来源 ferloom xiaomi_mouse（小米驱动 / issue #1080 实测）：2717:5111 接收器 / 5110 有线，FFEF 集合 Feature 64B report 05；set 05 01 16 00…，get 05 S1 16 03 CH LL，S=0 应答、S=1 等待，CH 1/3 电池 2 充电 4 满，LL 电量。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2717",
        "pid": "5111",
        "wired_pid": ""
      },
      {
        "vid": "2717",
        "pid": "5110",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFEF",
      "usage": null,
      "feature_len": 64,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "royal-kludge-mg6pro": {
    "schema_version": 1,
    "label": "Royal Kludge MG6 Pro 鼠标",
    "vendor": "Royal Kludge",
    "keywords": "Royal Kludge RK MG6 Pro 2E3C 00A6 00A5 00E6 00E5 鼠标",
    "notes": "来源 ferloom royal_kludge（BatteryHub royal_kludge.cpp / RK 网页驱动）：2E3C:00A6/00E6 接收器 FF00:0001、00A5/00E5 有线 FFF2:0001，65B 报告 00 01 01 02 01；回包 01 01 02 [3]bit4 应答 [4..5] mV [6..7] 电量 [10] 插入 USB；有线恒充电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2E3C",
        "pid": "00A6",
        "wired_pid": ""
      },
      {
        "vid": "2E3C",
        "pid": "00A5",
        "wired_pid": ""
      },
      {
        "vid": "2E3C",
        "pid": "00E6",
        "wired_pid": ""
      },
      {
        "vid": "2E3C",
        "pid": "00E5",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": "0x0001",
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "niceboy-zircon": {
    "schema_version": 1,
    "label": "Genesis Zircon 660 鼠标",
    "vendor": "Genesis",
    "keywords": "Genesis Zircon 660 Niceboy 331A 502D 鼠标",
    "notes": "来源 ferloom niceboy（TaskbarVitals niceboy.cpp；#425 USBPcap 实测）：331A:502D，0001:0000 33B report 05；请求 05 24 FA 48，回包 05 .. FA 48 [4..5] mV LE [6] 充电，mV=raw*990/240，按 4200→100% … 3200→20%，低于 3200 为 10%。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "331A",
        "pid": "502D",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FA02",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ajazz-5c2f": {
    "schema_version": 1,
    "label": "AJAZZ AJ159P / Red Square Airox SE 鼠标（249A:5C2F）",
    "vendor": "AJAZZ / Red Square",
    "keywords": "AJAZZ AJ159P AJ179 AJ179 V2 Red Square Airox SE Meetion 249A 5C2F 248A 5C2E 5D2E 5E2E 鼠标",
    "notes": "来源 ferloom ajazz_aj179（HaloBattery 抓包 / BatteryTray，Airox SE 实测）与 battery-hub 2.1.4 table.js（249A:5C2F AJAZZ AJ179 V2 实测 #105/#112/#351；有线 248A:5C2E/5D2E/5E2E 来自 AJAZZ config.xml 与 PR #353，有线未实机确认）：249A:5C2F interface 2，33B 无编号报告请求 00 10 …；回包 10 00/02 … 状态 0 ok/2 away，[12] 1 充电 2 满，[13] 电量 0..100，[14] linked，[31] sum([4..31]) 校验；型号串 G300 为 Red Square Airox SE。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2F",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "5C2E",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "5D2E",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "5E2E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-pulsefire-wireless": {
    "schema_version": 1,
    "label": "HyperX Pulsefire Haste / Haste Wireless / Pulsefire Dart 鼠标",
    "vendor": "极度未知 HyperX",
    "keywords": "HyperX Pulsefire Haste Haste Wireless Pulsefire Dart 03F0 028E 048E 0F8F 0951 1727 16E1 16E2 鼠标",
    "notes": "来源 ferloom hyperx_haste（OpenMouse mouse-protocol；Dart 按 BatteryHub hyperx.cpp / reverse-engineering）、BrimDeck HyperX.cs 与 HaloBattery hyperx_ngenuity：03F0:0F8F / 048E 与 0951:1727 为 Pulsefire Haste 线材、03F0:028E Haste Wireless 接收器、0951:16E1 Dart 接收器 / 16E2 Dart 线材，FF00 无编号报告；请求 00 51；Haste 回包 [4] 电量 1..100、[5] 1 充电 2 满电；Dart 回包 [1..4]=00 00 03、[4] 电量、[5]==1 充电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "028E",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "048E",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0F8F",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "1727",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "16E1",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "16E2",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 51",
      "out_len": null,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "astro-a30-f2": {
    "schema_version": 1,
    "label": "ASTRO A30 LIGHTSPEED 耳机",
    "vendor": "ASTRO",
    "keywords": "ASTRO A30 LIGHTSPEED 9886 0062 0050 004F 耳机 主动事件",
    "notes": "来源 battery-hub logitech-f2.js（#279）与 wushuai logitech_f2.py（HID++ 2.0 × Logitech F2 271B 帧，与 G735 同帧）：9886:0062，FF03:0001，双向 report F2 271B；1) 根 getFeature 01 04 取电池 feature index；2) 用该 index 调 function 0 读 [0] 电量 1..100、[2] 状态（1/2 充电）。battery-hub 3.0.0 新增 A30 9886:0050 / 004F（同帧同接口），并接受 A30 主动推送的 battery 事件：raw[0]=F2 raw[1]=00 raw[9]=F2 raw[10]=00 raw[11]=6 raw[16]=02 raw[17]=00 raw[19]<=100，level=raw[18]、state=raw[20]（1/2 充电）；0050 真机录得 67% 充电，上游称尚未在 A30 实机确认查询应答，由 native reader 在查询无应答时接受事件。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "9886",
        "pid": "0062",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "0050",
        "wired_pid": ""
      },
      {
        "vid": "9886",
        "pid": "004F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF03",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-avnera-headset": {
    "schema_version": 1,
    "label": "雷蛇 Razer Nari / Nari Ultimate / BlackShark V2 Pro (2020) / Barracuda X (2021) 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 Nari Essential Ultimate BlackShark V2 Pro 2020 Barracuda X 2021 051A 051C 051E 0528 0536 耳机",
    "notes": "来源 ferloom razer_nari、krisgfx9 razer_headset.cpp（Avnera 分支）与 battery-hub table.js：1532:051E Nari Essential、051C Nari、051A Nari Ultimate (接口 5)、0528 BlackShark V2 Pro (2020)、0536 Barracuda X (2021)，FF00:0001 Feature 64B report 0xFF；SET FF 0A 00 FD 04 12 F1 02 05，GET 回包 FF 0F 05 FE 12 04 1F 08 05 …；仅接受 [1]==0x0F 新鲜帧，[11] 0x09 充电 / 0x06 满电 / 1..3 电池，[12..13] mV 大端，[14] 粗电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "051E",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0536",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "051A",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "051C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0528",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "FF",
      "out_len": null,
      "in_len": 64
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          255
        ],
        [
          1,
          15
        ],
        [
          3,
          254
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 11,
        "when_charging": 9
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-barracuda-2-4": {
    "schema_version": 1,
    "label": "雷蛇 Razer Barracuda Pro / Barracuda 2.4 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 Barracuda 2.4 1532 053C 耳机",
    "notes": "来源 ferloom barracuda_pro（BatteryHub barracuda_pro；053A 同帧）：1532:053C，FF00 64B report 01 PA 帧；先写 01 80 07 50 41 0E 08 02 E1 01 开启近端，再查 01 80 08 50 41 08 08 03 21 电量（回包 [13]==cmd [14]∈{1,2} [15]=len [16]=值），2A 充电（值 !=0），最后写 E1 00 关闭远传。仅只读。VXE 侧未实机验证。 053A（Barracuda Pro）与 053C 同帧。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "053C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "053A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-kraken-v4": {
    "schema_version": 1,
    "label": "雷蛇 Razer Kraken V4 / V4 Pro / Kitty V3 Pro 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 Kraken V4 Pro 1532 056B 056C 耳机",
    "notes": "来源 ferloom kraken_v4 与 HaloBattery BlackSharkMtkProvider、battery-hub table.js、krisgfx9 razer_headset.cpp：1532:056B 有线（域 00）/ 056C 接收器（FF14）/ 0568 Kraken V4 Pro hub（FF00）/ 0588 Kitty V3 Pro（FF14），64B report 02；请求 02 00 60|seq 00 00 00 04 00 00 domain cmd … [62]=xor([0..62])；回包校验 seq/0x80/domain/cmd/op 1/len 1..48/checksum，值 [13]；先 21 电量 ≤100，20ms 后 2A 充电==1。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "056B",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "056C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0568",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0588",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0567",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rog-strix-go-wired": {
    "schema_version": 1,
    "label": "ASUS ROG Strix Go 2.4 (USB) 耳机",
    "vendor": "华硕 ASUS",
    "keywords": "ASUS 华硕 ROG Strix Go 2.4 USB 0B05 18D7 耳机",
    "notes": "来源 battery-hub table.js、HaloBattery AsusProvider 与 Octans prototable：0B05:18D7 是 ROG Strix Go 2.4 的有线 USB 变体，沿用 18D6 的 Avnera 请求 FF 08 00 FD 04 12 F1 03 52 01 与 64B Feature 0xFF 应答；有线恒视为充电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18D7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "FF",
      "out_len": null,
      "in_len": 64
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "roccat-kone-pro-air": {
    "schema_version": 1,
    "label": "ROCCAT Kone Pro Air 鼠标",
    "vendor": "ROCCAT 冰豹",
    "keywords": "ROCCAT 冰豹 Kone Pro Air 1E7D 2C8E 2C92 鼠标",
    "notes": "来源 krisgfx9 roccat.cpp（eruption / OpenMouse mouse-protocol）：1E7D:2C8E 接收器 FF00、2C92 有线 FF13 interface 1，65B 无编号帧；请求 00 90 0A；回包 90 0A 04 00 00 LL（[5] 电量 %），有线恒为充电；03 睡眠。上游标注未实机确认。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1E7D",
        "pid": "2C8E",
        "wired_pid": ""
      },
      {
        "vid": "1E7D",
        "pid": "2C92",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "roccat-kone-xp-air": {
    "schema_version": 1,
    "label": "ROCCAT Kone XP Air 鼠标",
    "vendor": "ROCCAT 冰豹",
    "keywords": "ROCCAT 冰豹 Kone XP Air 1E7D 2CB2 2CB6 鼠标",
    "notes": "来源 krisgfx9 roccat.cpp / roccat_xp_air_protocol.h（konexp PROTOCOL-XP-AIR.md 实机确认）：1E7D:2CB2 有线 target 0 / 2CB6 接收器 target 1，FF03:FF00 interface 2 Feature 30B report 06；请求 06 target cmd op 07 长度 0；先只读链路检查 target0 cmd0 op04→05（status 08，op05 [13]==1 已连接），再查 cmd 44 op 07，status 08，data[1] [6] 0 充电/1 无线、[7] 电量 %。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1E7D",
        "pid": "2CB2",
        "wired_pid": ""
      },
      {
        "vid": "1E7D",
        "pid": "2CB6",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "5017",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF03",
      "usage": "0xFF00",
      "interface": 2,
      "feature_len": 30,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "06",
      "out_len": null,
      "in_len": 30
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "roccat-syn-max-air": {
    "schema_version": 1,
    "label": "ROCCAT Syn Max Air 耳机",
    "vendor": "ROCCAT 冰豹",
    "keywords": "ROCCAT 冰豹 Syn Max Air 1E7D 3A3F 耳机",
    "notes": "来源 krisgfx9 roccat.cpp（Swarm USBPcap 抓包，固件 1.08）：1E7D:3A3F 接收器 FF00:0001 64B 无编号；请求 00 8A 07 06 01；回包 8A 83 06 02 [4] 粗档位 [6..7] mV LE [10] 充电；按实机放电曲线 4080→100 … 3500→0 换算百分比，充电时终端电压偏高仍给出曲线值。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1E7D",
        "pid": "3A3F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-barracuda-x-2022-ys": {
    "schema_version": 1,
    "label": "Razer Barracuda X (2022) 耳机",
    "vendor": "雷蛇 Razer",
    "keywords": "Razer 雷蛇 Barracuda X 2022 1532 054E 0550 耳机",
    "notes": "来源 ferloom barracuda_x / krisgfx9 razer_headset.cpp / battery-hub barracuda-x.js（Airoha RACE 桥接）：1532:054E/0550 YS-Tech 帧 02 80 len crcLo crcHi（CRC-16/XMODEM 覆盖 64B 且 CRC 位补零），GetInputReport 02 应答 'O'/'F'；RACE 50 41 group seq body，50 49 回包；先 0E 02 E1 01 进远端（失败/无回应视为耳机离线），查 08 03 21 00 00 电量 ≤100，再查 2A 有线==1；无论成功都发 E1 00 退出远端。上游限频 60s，本 profile sampling.min_interval_s=60。仅只读。VXE 侧未实机验证。 0552 为 Macronix 桥接修订（报告 01，[01 40] 进 app 模式，无 CRC/O-F 应答），由读取器同帧处理。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "054E",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0550",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0552",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last",
      "min_interval_s": 60
    }
  },
  "jbl-quantum-hidv3": {
    "schema_version": 1,
    "label": "JBL Quantum 650 Wireless 耳机（HIDV3）",
    "vendor": "JBL",
    "keywords": "JBL Quantum 650 520 850 950 Wireless 0ECB 2125 2126 FF12 耳机",
    "notes": "来源 ferloom jbl_hidv3（BatteryHub jbl.cpp，JBL QuantumENGINE；Quantum 650 接收器实机验证）：0ECB:2125 接收器 / 2126 有线，FF12 Feature 11B report 88；SET 88 00 DD 01 00 01 00 02 00 0D 00，回包 Input 86 00 DD 01 00 01 … [10] bit7=错误，[11..13]=0D 00，[13..15] 非零，[15] 低 7 位电量、bit7 充电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "2125",
        "wired_pid": ""
      },
      {
        "vid": "0ECB",
        "pid": "2126",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF12",
      "usage": null
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ninjutso-ten-sora3": {
    "schema_version": 1,
    "label": "Ninjutso Ten / Ten Air / Sora V3 鼠标",
    "vendor": "Ninjutso",
    "keywords": "Ninjutso Ten Ten Air Sora V3 093A E010 E020 EB01 EB02 鼠标",
    "notes": "来源 ferloom ninjutso / krisgfx9 ninjutso.cpp 与 myfinder：093A:EB01/E020 Ninjutso Ten、EA01 Ten Air、EB03/E021 Ten Air Pro，EB02 接收器 / E010 有线 Sora V3，FF01:0001 Feature 16B report 06；请求 06 cmd 00 00 01；除 E010 外先查 13 在线==1，再 12 电量、11 充电（≠0）；EB02 需产品串精确 Ninjutso Sora V3，Sora V3 电量 1..100。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "EB01",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "E020",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "E010",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "EB02",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "EA01",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "EB03",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "E021",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF01",
      "usage": "0x0001"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "sprime-pm1": {
    "schema_version": 1,
    "label": "Sprime PM1 鼠标",
    "vendor": "Sprime",
    "keywords": "Sprime PM1 1915 AC11 AC12 AC13 AC1C AD8C 鼠标",
    "notes": "来源 ferloom ninjutso / krisgfx9 sprime：1915:AC1C/AD8C 接收器、AC11/AC12/AC13 有线，FFA0:0001 Feature 32B report 05；请求 05 15 00 00 01（最多 4 次 SetFeature/15ms/GetFeature）；回包 05 15 … [9] 电量（满电 [11] 非零时 100）、[10] 充电、[11] 满电、[12] 在线（接收器须 1）。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "AC1C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AD8C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AC11",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AC12",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "AC13",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFFA0",
      "usage": "0x0001"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "pulsar-fusion2": {
    "schema_version": 1,
    "label": "派世 Pulsar XS-1 / X2A v3 鼠标",
    "vendor": "派世 Pulsar",
    "keywords": "Pulsar 派世 X2 V3 eS Feinmann FO1 8K 1K 3402 3406 5402 5403 5404 鼠标",
    "notes": "来源 ferloom pulsar / krisgfx9 pulsar.cpp / battery-hub table.js：3710:3402 X2 V3 有线、3406 X2 V3 eS 有线、5402 1K、5403 8K、5404 Feinmann FO1 8K，FFFF:0001 Feature 65B report 0；请求 00 08 81 01 … 含 [63..65] 和；回包 [1] 状态（01 应答 / 02 待定 / 05 未连接）、[2..5]=08 81 01、[7] 电量 ≤100（FF 无读数），有线恒充电、接收器 0 视为未连接。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3402",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "3406",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "5402",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "5403",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "5404",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "3404",
        "wired_pid": ""
      },
      {
        "vid": "484D",
        "pid": "1002",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFFFF",
      "usage": "0x0001"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "pulsar-b4": {
    "schema_version": 1,
    "label": "Pulsar PRO Dongle / ZYWOO The Chosen X（B4 邮箱）",
    "vendor": "派世 Pulsar",
    "keywords": "Pulsar 派世 PRO Dongle ZYWOO The Chosen X 3710 5405 7401 鼠标",
    "notes": "来源 ferloom pulsar / krisgfx9 pulsar.cpp / battery-hub pulsar.cpp：3710:5405 PRO Dongle（无线）/ 7401 ZYWOO The Chosen X 有线，0001:0000 65B 无编号；请求 00 B4 …；回包 B4 [1] 电量 ≤100、[5]=0x40、[6] 充电（0/1）。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5405",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "7401",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0x0001",
      "usage": "0x0000"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 B4",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          180
        ],
        [
          5,
          64
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "scyrox-v12l-v8s": {
    "schema_version": 1,
    "label": "Scyrox V12L / V8s 鼠标（395A）",
    "vendor": "赛洛斯 Scyrox",
    "keywords": "Scyrox 赛洛斯 V12L V8s 395A 0004 000E 鼠标",
    "notes": "来源 Octans prototable/family_request 与 myfinder driver_queries：395A:0004 V12L、395A:000E V8s，FF00:0002 MI2 64B；请求 08 2E … 末字节 sum([0..62])（0x36）；回包 [0]=08 [1]=2E [6]=1 在线、[4] 电量、[5] 充电、[63] 校验和。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "0004",
        "wired_pid": ""
      },
      {
        "vid": "395A",
        "pid": "000E",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF00",
      "usage": "0x0002"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 2E",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 63,
        "target": 63,
        "endian": "little",
        "out": "raw",
        "zero_target": true
      }
    },
    "response": {
      "min_length": 64,
      "exact_length": 64,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          46
        ],
        [
          6,
          1
        ]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 600,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "8bitdo-retro87": {
    "schema_version": 1,
    "label": "八位堂 8BitDo Retro 87 键盘",
    "vendor": "八位堂 8BitDo",
    "keywords": "8BitDo Retro 87 Keyboard 2DC8 202E 2028 键盘",
    "notes": "来源 krisgfx9 eightbitdo.cpp / ferloom more_devices / Octans：2DC8:202E 接收器、2028 有线，FFA0:0001 64B；无编号输出 81 04 cmd；接收器先 0B 查在线（回包 02 04 C0 未连接或 [10]==0），再 0A 查电量 [10] ≤100；有线跳 0B 且 <100 视为充电。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2DC8",
        "pid": "202E",
        "wired_pid": ""
      },
      {
        "vid": "2DC8",
        "pid": "2028",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFFA0",
      "usage": "0x0001"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "gamesir-sapjoy": {
    "schema_version": 1,
    "label": "盖世小鸡 GameSir NovaPro / Super Nova 手柄",
    "vendor": "盖世小鸡 GameSir",
    "keywords": "GameSir 盖世小鸡 NovaPro Super Nova Tarantula Pro 3537 100E 103E 1050 手柄",
    "notes": "来源 ferloom/krisgfx9 gamesir_sapjoy 与 battery-hub table.js（GameSir 客户端；NovaPro 实机）：3537:100E NovaPro 有线、103E Super Nova/Tarantula Pro 接收器、1050 Tarantula Pro 接收器，FFA0 32B→64B；请求 07 03 0A 01，回包 06 len 0A 01 … [13] 电量 0..100，FF=充电中；电量 0 视为离线。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "100E",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "103E",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "1050",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFFA0",
      "usage": null
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "eweadn-a5pro": {
    "schema_version": 1,
    "label": "EWEADN A5 Pro / LEOBOG GM3 鼠标（BYCOMBO 520B）",
    "vendor": "EWEADN / LEOBOG",
    "keywords": "EWEADN A5 Pro LEOBOG GM3 258A 0136 0138 520B 鼠标",
    "notes": "来源 Octans family_request（BYCOMBO）、Voltide EweadnA5ProProvider 与 wushuai leobog_gm3：258A:0138 接收器 / 0136 有线，FF02:0002 Feature 519..520B report 09；帧 [09, sum(cmd..len), cmd, arg, 01, 00, 01, 00]；接收器先 07 00 查在线 [8]≠0，再 09 01 查电量 [8]，有线或 FF 视为充电；校验回包 [0]=09,[2]=cmd,[3]=arg,[4]=01,[6]=01,[7]=00。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0136",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "0138",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF02",
      "usage": "0x0002"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "asus-tuf-h3": {
    "schema_version": 1,
    "label": "ASUS TUF Gaming H3 Wireless 耳机",
    "vendor": "华硕 ASUS",
    "keywords": "ASUS 华硕 TUF Gaming H3 Wireless 0B05 1963 耳机",
    "notes": "来源 battery-hub table.js、Octans prototable 与 HaloBattery AsusProvider：0B05:1963，FF00 Feature 64B report FF；SET FF 07 00 FD 04 0C F1 02 01，回包 FF 12 05 FE … [9]=05 充电/03 电池/0A 无信息、[11..12] 电压 mV LE；按 3320→0 … 4150→100 插值并向上取 25% 档。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1963",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF00",
      "usage": null
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "maono-microphone": {
    "schema_version": 1,
    "label": "MAONO PD200W / DGM20W 无线麦克风",
    "vendor": "MAONO",
    "keywords": "MAONO PD200W DGM20W 352F 040E 041A 麦克风",
    "notes": "来源 ferloom maono / krisgfx9 maono.cpp / HaloBattery MaonoProvider（PD200W 实测；DGM20W #592）：352F:040E PD200W、041A DGM20W，000C:0001 interface 3，64B report C4；请求 C4 09 00 00 04 42 00 <checksum LE>（register 0042）；回包 C4 len 00 00 04 寄存器对…校验和，0042 值为电量 ≤100（0=关机）。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "352F",
        "pid": "040E",
        "wired_pid": ""
      },
      {
        "vid": "352F",
        "pid": "041A",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0x000C",
      "usage": "0x0001",
      "interface": 3
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-k5max": {
    "schema_version": 1,
    "label": "Keychron K5 Max 键盘",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron K5 Max 3434 0A50 键盘",
    "notes": "来源 ferloom keychron.rs / HaloBattery KeychronProvider：3434:0A50，FF60:0061 无编号 32B；发 A4 查询，回包 A4 [1] 电量 ≤100、[2..4] mV、[4] 状态（1 充电/2 满电），首次可能唤醒链路故重试一次。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0A50",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF60",
      "usage": "0x0061"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "keychron-k10he": {
    "schema_version": 1,
    "label": "Keychron K10 HE ANSI 键盘",
    "vendor": "渴创 Keychron",
    "keywords": "Keychron K10 HE ANSI 3434 0EA0 键盘",
    "notes": "来源 ferloom keychron.rs：3434:0EA0 仅被动监听约 2.6s，固件约每 2s 推送 A4 帧；[5..7]=04 01（2.4G 传输、K10 HE 型号），[1] 电量 ≤100、[4] 状态。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0EA0",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF60",
      "usage": "0x0061"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rapoo-v700diy-passive": {
    "schema_version": 1,
    "label": "雷柏 Rapoo V700DIY 键盘",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo 雷柏 V700DIY 24AE 4824 键盘",
    "notes": "来源 Octans prototable/family_request（V700DIY）与 wushuai rapoo.py：24AE:4824，FF00 被动监听；report BD 01 … [7] 状态 1/2、[8] 电量 ≤100（2 充电），或回退 report 07 状态 1..3（2/3 充电）。只读不写。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "4824",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF00",
      "usage": null
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 10,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          189
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "when_charging": 2
      }
    }
  },
  "dareu-eh925-passive": {
    "schema_version": 1,
    "label": "DAREU EH925 耳机",
    "vendor": "达尔优 DAREU",
    "keywords": "DAREU 达尔优 EH925 260D 2033 耳机",
    "notes": "来源 wushuai dareu_headset.py：260D:2033 interface 3 集合 008C:0001，64B 输入 report 02 被动推送；[1] 高半字节 0x10、低半字节 2（完成），[4] 电量 1..100，无充电位；心跳 02 10 01 00 01…。只读不写。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "2033",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0x008C",
      "usage": "0x0001",
      "interface": 3
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 30,
      "initial_wait_ms": 3000
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          2
        ]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    }
  },
  "vgn-siren-v2": {
    "schema_version": 1,
    "label": "VGN Siren V2 耳机",
    "vendor": "VGN",
    "keywords": "VGN Siren V2 391D 0003 0010 耳机",
    "notes": "来源 Octans family_request 与 wushuai vgn_siren_v2：391D:0003/0010，interface 3 FF80?（wushuai 008C:0001 13B 输入 report 02），65B 输出 report 02；请求 02 0B 01；回包 0B 01 … [3] 原始档位（FF→10%，0..9→(raw+1)*10%）。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "0003",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "0010",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0x008C",
      "usage": "0x0001",
      "interface": 3
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "valkyrie-vk-m3-lite-wired": {
    "schema_version": 1,
    "label": "Valkyrie VK M3 Lite 鼠标（有线，0x30 共享帧）",
    "vendor": "Valkyrie",
    "keywords": "Valkyrie VK M3 Lite 249A 5C2E 鼠标",
    "notes": "来源 Octans prototable/family_request（EWEADN 0x30 共享协议）：249A:5C2E Valkyrie VK M3 Lite 有线，FF01:0010 33B；请求 00 10 …，回包 10 00 … [13] 电量、[12] 充电、[14] 在线、[31] 校验和（与 AJAZZ 5C2F 同帧）。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2E",
        "wired_pid": ""
      }
    ],
    "match": {
      "require_pid_hit": false,
      "usage_page": "0xFF01",
      "usage": "0x0010"
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "orbital-pathfinder": {
    "schema_version": 1,
    "label": "Orbital Pathfinder V1 鼠标",
    "vendor": "Orbital",
    "keywords": "Orbital Pathfinder V1 1915 0746 0747 鼠标",
    "notes": "来源 ferloom darmoshark_m3pro / OpenMouse orbital（Pathfinder V1 实机确认）：1915:0746 接收器 / 0747 有线，FF0A:0001（Windows 部分报告 0001:FF0A），65B 无编号；请求同 Nordic 帧 op 41/01 00 81 01 + 校验 0xA1；回包 [0]=op [2]=0x8E [3]=1、校验和 0xA1、[5] 状态（0 电池 / 1 或 3 充电 / 2 满电）、[6] 电量 0..100。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0746",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "0747",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rawm-mouse": {
    "schema_version": 1,
    "label": "RAWM SA / ES 系列鼠标",
    "vendor": "RAWM",
    "keywords": "RAWM HS Receiver 1915 2346 232A 232B 2335 2336 233B 233C 2347 234B 鼠标",
    "notes": "来源 ferloom rawm（BatteryHub rawm.cpp / RAWM HUB 设备表；1915:2346 实测）：1915:2346 及同系列 232A/232B/2335/2336/233B/233C/2347/234B 接收器，FF00:0001 65B 无编号；输出 0 先写 info（C0 8D 01 0D 03 00 + Unix 时间 LE32）与 status（87 06 07 42…），读取 1500ms；收集 C0 8L 载荷为流，解析 JSON battery/chr 或事件 FF FF FF FF 0B 05 17 LL CC。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "2346",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "232A",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "232B",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "2335",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "2336",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "233B",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "233C",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "2347",
        "wired_pid": ""
      },
      {
        "vid": "1915",
        "pid": "234B",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "turtle-beach-stealth-pro": {
    "schema_version": 1,
    "label": "Turtle Beach Stealth Pro 耳机",
    "vendor": "Turtle Beach",
    "keywords": "Turtle Beach Stealth Pro 10F5 229B 229E 耳机",
    "notes": "来源 Octans family_request（VAR_INDEP_TURTLEBEACH_GSI）：10F5:229B 接收器 / 229E 有线，FF13:0001 62B；Swarm-II 顺序写 SInf（06 18 00 05 5A…SInf）→ GSI（…SGSI）→ GSI 改 [12]=11 [13]=01，每次 45ms 后 GetInputReport 07，收集 [3..3+[1]] 流，解析含 GSI/KVP 的 JSON 中 240 电量 0..100、250 充电 0/1。仅只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "229B",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "229E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": null
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}"#;

/// Issue #23 设备适配：独立块避免触碰前三块原始 98 条 golden 快照。
const COMMUNITY13_JSON: &str = r#"{
  "iton-l8-air": {
    "id": "iton-l8-air",
    "schema_version": 1,
    "label": "机械师 L8 Air 鼠标（ITON）",
    "vendor": "机械师 MACHENIKE",
    "keywords": "L8 Air ITON 机械师 MACHENIKE 2.4G 有线 鼠标 369B 0054 0053",
    "notes": "来源 wushuai0802/myfinder（AGPL-3.0，仅取协议事实）：369B:0054（2.4G 接收器）/ 369B:0053（有线）L8 Air 鼠标，FFA0:0002 64 字节，A0 02 查询，回 A1 02 + TLV；标签 02 25 后一字节为电量：1..=100 百分比（0xBC=充电中电量不可用，0xBD=已充满 100%，专用解析 hid::parse_iton_l8_air）。上游标 C 级待实机验证，Issue #23 提交者实测（2.4G 0x61=97%）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0054",
        "wired_pid": "0053"
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0002",
      "ignore_usage_page": false,
      "require_pid_hit": true
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "A0 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true,
      "write_mode": "write_file",
      "transform": "none",
      "access": "write"
    },
    "response": {
      "markers": [
        [0, 161],
        [1, 2]
      ],
      "exact_length": 64,
      "min_length": 4,
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1.0,
        "add": 0.0,
        "anchor": {
          "pattern": "02 25",
          "offset": 2
        }
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "razer-blackshark-hyperspeed": {
    "schema_version": 1,
    "label": "雷蛇 Razer BlackShark V2 HyperSpeed 耳机",
    "keywords": "Razer 雷蛇 BlackShark V2 HyperSpeed 0565 056E 耳机",
    "vendor": "雷蛇 Razer",
    "notes": "来源 krisgfx9 razer_headset.cpp / myfinder（AGPL-3.0，仅取协议事实）：1532:0565 2.4G 接收器（FF14:0001，FF00 回退）与 056E 有线（域 00），64B 报告 02：02 00 60|seq 00 00 00 04 00 00 域 cmd … [62]=xor(0..61)；只读 GET 21 电量（回包 [13]）、GET 2A 充电（>0 充电）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0565",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "056E",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 64,
      "markers": [],
      "level": {
        "offset": 13,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 14,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 650,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "razer-blackshark-v3x": {
    "schema_version": 1,
    "label": "雷蛇 Razer BlackShark V3 X 耳机",
    "keywords": "Razer 雷蛇 BlackShark V3 X 057C 057D 0A5B 1021 耳机",
    "vendor": "雷蛇 Razer",
    "notes": "来源 krisgfx9 razer_headset.cpp（OpenRazer PR #2899，仅取协议事实）：1532:057D 接收器（0A5B Xbox / 1021 PlayStation）与 057C 有线，接口 0 的 64B Feature Report 07：07 txid 00 00 00 02 07 cmd … [62]=xor(3..60)；GET class 07 cmd 80 电量、cmd 84 充电（1 充）；回包 [1]=02 成功/01 忙、[2]=txid、[7]=07、[8]=cmd、[10]=值。只读，至少 5 分钟查一次。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "057D",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "057C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A5B",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "1021",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "00",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 63,
      "markers": [],
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 650,
      "total_timeout_s": 4.5,
      "pick": "last",
      "min_interval_s": 300
    }
  },
  "hecate-g5m-pro-dual8k": {
    "schema_version": 1,
    "label": "漫步者 HECATE G5M PRO Dual 8K 鼠标",
    "keywords": "HECATE 漫步者 G5M PRO Dual 8K D3F9 D3F8 鼠标",
    "vendor": "漫步者 HECATE",
    "notes": "来源 krisgfx9 hecate_g5m_pro.cpp（实机抓包）：35BB:D3F9 2.4G 接收器 / 35BB:D3F8 有线，FFA0:0002 64B，A0 02 → A1 02 + TLV；[26]=02 [27]=25 [28]=01 [29]=电量（1..100）或 0xBC=有线充电无百分比；有线 [30..33]=02 26 01 03 为外接电（满电 100）。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D3F9",
        "wired_pid": "D3F8"
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "A0 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 34,
      "markers": [
        [
          0,
          161
        ],
        [
          1,
          2
        ]
      ],
      "level": {
        "offset": 29,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 33,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "aula-hfd-2g4-keyboard": {
    "schema_version": 1,
    "label": "狼蛛 AULA / 狼途 LANGTU / 黑爵 键盘",
    "keywords": "AULA 狼蛛 LANGTU 狼途 F87 Pro V2 C MINI60HE MAX NOVA98 T87 Ultra 键盘",
    "vendor": "狼蛛 AULA",
    "notes": "来源 wushuai0802 myfinder（aula_f87v2c.py，AGPL-3.0，仅取协议事实）与 battery-hub table.js（MIT）：0C45:FEFC 接收器 FF80:0001 33B 无编号；请求 00 AA 10 18 00 → 回包 55 10 18 00 …，电量 [25]（1..100，0 视为休眠）；AULA 身份 38A6:2712/2738/2747（回复 [12..16]）或 Mode C（狼途 T87 Ultra / AULA MINI60HE MAX / NOVA98）。battery-hub 2.1.4：回包 [26] 充电态 1 或 2 均算充电（原仅认 1）；电量 [25]（1..100，0 视为休眠）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF80",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 18 00",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          16
        ],
        [
          2,
          24
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 26,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 750,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "gamebooster-gb": {
    "schema_version": 1,
    "label": "SXS W908 / W909 2.4G 鼠标",
    "keywords": "GAMEBOOSTER GB-WM18W 36A4 B6A4 B832 FURYCUBE G11 AULA SC580 EVO Fantech KANATA EWEADN G2 SE SXS 鼠标",
    "vendor": "GAMEBOOSTER",
    "notes": "来源 krisgfx9 gamebooster.cpp：36A4:4000/4001、B6A4:4000/4001、B6A4:40C1/40A1/4091/4101/4100、36A4:4080/4081、B832:0010/0011（FURYCUBE G11 选择字节 0x10）；FF01:0001 41B Feature 06：SET [06 00 sel 81 seq 00 00 00 03 00 …] 约 80/310ms 后 GET，回包 [0]=06 [3]=81 [4]=seq [8]!=0；电量 r[10] 低 7 位、bit7 充电；r[9]=连接位。只读。VXE 侧未实机验证。 B6A4:40C1/4101 与既有 langtu-m8led 同帧（Feature 06），保留在 langtu-m8led 条目不重复收录。",
    "known_ids": [
      {
        "vid": "36A4",
        "pid": "4001",
        "wired_pid": ""
      },
      {
        "vid": "36A4",
        "pid": "4000",
        "wired_pid": ""
      },
      {
        "vid": "B6A4",
        "pid": "4001",
        "wired_pid": ""
      },
      {
        "vid": "B6A4",
        "pid": "4000",
        "wired_pid": ""
      },
      {
        "vid": "B6A4",
        "pid": "40A1",
        "wired_pid": ""
      },
      {
        "vid": "B6A4",
        "pid": "4091",
        "wired_pid": ""
      },
      {
        "vid": "B6A4",
        "pid": "4100",
        "wired_pid": ""
      },
      {
        "vid": "36A4",
        "pid": "4081",
        "wired_pid": ""
      },
      {
        "vid": "36A4",
        "pid": "4080",
        "wired_pid": ""
      },
      {
        "vid": "B832",
        "pid": "0011",
        "wired_pid": ""
      },
      {
        "vid": "B832",
        "pid": "0010",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 00 00 81 01 00 00 00 03 00",
      "out_len": 41,
      "in_len": 41,
      "read_matching": true
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          0,
          6
        ],
        [
          3,
          129
        ]
      ],
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 0,
        "max": 127,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 10,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "scuf-blitzwave": {
    "schema_version": 1,
    "label": "SCUF Nemesis Pro / Nemesis Pro 8K 手柄（Blitzwave）",
    "keywords": "SCUF Nemesis Pro 8K 1B1C 3A41 3A42 3A3F 3A40 手柄",
    "vendor": "SCUF",
    "notes": "来源 krisgfx9 scuf.cpp / scuf_protocol.h（gambit-hid-pool.js）：1B1C:3A42 接收器未连接 / 3A41 已连接 / 3A3F、3A40 有线；FF42:0001 65B 双向，报告 02 + COBS(<cmd u16 LE><payload><crc16 LE>) 00，hdr0=version|source<<2|dest<<5，hdr1=pipe|session<<4，CRC-16/CCITT-FALSE；会话命令 0、电量 29（data[0] 电量、data[1] 充电状态 0/1/2）、释放 1；接收器 host=3、有线 host=2，控制器 4。只读，结束必释放会话。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "3A41",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "3A42",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "3A3F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "3A40",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF42",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "akko-hfd-receiver": {
    "schema_version": 1,
    "label": "艾酷 Akko / 御斧 ROYALAXE 键盘",
    "keywords": "Akko 艾酷 御斧 ROYALAXE R87 R100 Y98 2.4G 接收器 25A7 2420 键盘",
    "vendor": "艾酷 Akko",
    "notes": "来源 krisgfx9 akko_keyboard.cpp / docs/akko_keyboard_receiver.md：25A7:2420，接口 0 键盘集合 0001:0006 无编号 65B Feature：先 0x83 状态查询（SET [83 00×6 7C …]，GET 回 [00 LL CH 01 00 01]），失败回退 FD（回 AA 55）→ FB（回 01 LL 0x 01）；电量 [1] 1..100，0x83 有充电位；只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0006",
      "interface": 0,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "83 00 00 00 00 00 00 7C 00",
      "out_len": 65,
      "in_len": 65
    },
    "response": {
      "min_length": 6,
      "markers": [],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 2,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "xiaomi-mouse4-pro": {
    "schema_version": 1,
    "label": "小米 Xiaomi Mi Mouse 4 Pro 鼠标",
    "keywords": "Xiaomi 小米 Mi Mouse 4 Pro 50FC 鼠标",
    "vendor": "小米 Xiaomi",
    "notes": "来源 krisgfx9 xiaomi.cpp（2026-12-16 网页驱动抓包）：2717:50FC 2.4G 接收器，FF03:0000 32B 无编号；只读查询 OUT 00 00 16 00…，回包（剥零）16 02 01 PP；电量 [3] 1..100、无充电位；30 分钟无帧视为休眠。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2717",
        "pid": "50FC",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF03",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 00 16",
      "out_len": 32,
      "in_len": 32,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          22
        ],
        [
          1,
          2
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "atk-nearlink-evision": {
    "schema_version": 1,
    "label": "艾泰克 ATK NearLink EVISION 鼠标",
    "keywords": "ATK 艾泰克 NearLink EVISION X1 F1 A9 Ultimate 108C 1179 108B 1156 11B5 鼠标",
    "vendor": "艾泰克 ATK",
    "notes": "来源 wushuai0802 myfinder atk_nearlink.py（ATK HUB v3.2.35 WebHID 协议，仅取协议事实）：373B:108C/1179 无线 8K 报告 05、373B:108B/1156/11B5 有线报告 04，FFB2:0001 64B：输出 <rid> <seq lo> 00 1A …；回包 [0]=rid [1]=seq [2]=00 [3]!=FF [8] 电量 1..100、[9] 充电；全零/回显/0xFF 拒绝。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "108C",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1179",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "108B",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1156",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "11B5",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFB2",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "05 01 00 1A",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 500,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "zhuaudio-dailing": {
    "schema_version": 1,
    "label": "竹林鸟 ZhuAudio / 戴灵 DaiLing 2.4G 耳机（3654:5055）",
    "keywords": "ZhuAudio 竹林鸟 DaiLing 戴灵 ZG4 G3 耳机 3654 5055",
    "vendor": "竹林鸟 ZhuAudio",
    "notes": "来源 krisgfx9 zhuaudio.cpp / ferloom issue #5026：3654:5055，接口 4（FF05:0001 或 FF02:0002）64B；hello CD 07 AA 5A CC <crc16/ARC> 01 0k（k=2..7），subscribe CD EE 80 …（side 07/08），回包 CE EE 80 00 08 00 FF 07 04 07 LL 00 00 AA 中 [10] 为电量 1..100；只读、无充电位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "5055",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": null,
      "interface": 4,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 14,
      "markers": [],
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "durgod-k330w-passive": {
    "schema_version": 1,
    "label": "杜伽 DURGOD K330W 键盘（Infinite Link V2 被动）",
    "keywords": "DURGOD 杜伽 K330W Infinite Link 8041 键盘",
    "vendor": "杜伽 DURGOD",
    "notes": "来源 wushuai0802 myfinder durgod_k330w_passive.json（Durgod Zeus Engine 静态分析，仅取协议事实）：2F68:8041，MI_02 FFC2:0002，65B 无编号输入；只接受 83 07 E3 帧、flags [3]&EF==0、配对 PID 01C1、[6]=0 非底座、[7]=1 状态，[8] 电量 1..100；只监听不发送。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2F68",
        "pid": "8041",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC2",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 65
    },
    "passive": {
      "stale_after_s": 60,
      "initial_wait_ms": 650
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          131
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 650,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rog-raikiri-2": {
    "schema_version": 1,
    "label": "华硕 ROG Raikiri II 手柄",
    "keywords": "ASUS ROG 华硕 Raikiri II 1C92 手柄",
    "vendor": "华硕 ROG",
    "notes": "来源 battery-hub table.js（HaloBattery Raikiri 构建，实机 65% 对齐 Armoury Crate）：0B05:1C92 接收器 FF03:0001 64B，只读 B0 12 04 → 回包 B0 12 04 00 00 LL … [10]=充电 1；B0 FF AA 为无应答。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1C92",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF03",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B0 12 04",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 11,
      "markers": [
        [
          0,
          176
        ],
        [
          1,
          18
        ],
        [
          2,
          4
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "turtle-beach-stealth600": {
    "schema_version": 1,
    "label": "乌龟海岸 Turtle Beach Stealth 600 Gen 3 耳机",
    "keywords": "Turtle Beach 乌龟海岸 Stealth 600 Gen 3 600X 600P 600PC 10F5 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "notes": "来源 krisgfx9 turtlebeach.cpp（issue #243，600X 发射器实机）：10F5:2232/223C/2235/2238/2242/224C/224E，FF13:0001 62B 报告 06/07；无 0x9942，直接 GET /GSI 带 8 字节 token（06 16 00 05 5A 12 00 02 99 48 01 … token×8 B3 GSI），JSON \"240\" 电量、\"250\" 充电（1 充）。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "2232",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "223C",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2235",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2238",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2242",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "224C",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "224E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF13",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00",
      "out_len": 62,
      "in_len": 62,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "cosmic-byte-orbit": {
    "schema_version": 1,
    "label": "Cosmic Byte Aether 鼠标（Orbit 协议）",
    "keywords": "Cosmic Byte Aether Orbit 248A 5B4A 5B49 鼠标",
    "vendor": "Cosmic Byte",
    "notes": "来源 battery-hub cosmic-byte.js（248A:5B4A 接收器 / 5B49 有线，Orbit 网页配置器 1.6.0）：FF05:0001 被动 Input Report 09，byte1 电量 ≤100（09 8x 为命令回显）；有线恒 100 视为充电；打开后可发一次 Feature Report 9 [09 81 01] 问候。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "5B4A",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "5B49",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 64
    },
    "passive": {
      "stale_after_s": 60,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 2,
      "markers": [
        [
          0,
          9
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 2500,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "io-graphite-2-pro": {
    "schema_version": 1,
    "label": "IO by Red Square / 狼蛛 AULA 耳机",
    "keywords": "IO by Red Square Graphite 2 Pro Wireless 4C4A 4155 耳机",
    "vendor": "IO by Red Square",
    "notes": "来源 krisgfx9 graphite.cpp（JieLi 4C4A:4155 接收器，FF22:0001 64B Feature 邮箱，bcdDevice 0x0012）：AA 01 握手 → AA 03 <len> <addr> 读 MCU RAM 0x0100A078：充电状态 +0x142、电压 +0x160 mV、固件缓存百分比 +0x1D5（不可用时按电压查表）；需先确认模块指针 *0x0100F9F8==0x0100F9C0，避免误认同 PID 的 G435 JieLi。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "4C4A",
        "pid": "4155",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF22",
      "usage": "0x0001",
      "feature_len": 64,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "AA 01",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1500,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "pulsar-es": {
    "schema_version": 1,
    "label": "派世 Pulsar eS 鼠标（Xlite / X2）",
    "keywords": "Pulsar 派世 eS Xlite X2 LINK 8K 5602 9604 9605 鼠标",
    "vendor": "派世 Pulsar",
    "notes": "来源 HaloBattery pulsar_es.json 与 Pulsar Bibimbap 网页驱动（bb.pulsar.gg，v1.2.3，仅取协议事实）：3710:5602 eS LINK 8K 接收器 / 9604 eS Xlite 有线 / 9605 eS X2 有线，FF05:0001 Feature 64B（接口 1）复用 VAXEE 0E A5 帧：0E A5 0B 01 01 读电量（[5] 0..20 ×5），0E A5 10 01 01 读充电（1=充电；有线恒充电）；0xFF 忙/状态 3 待定重试；本 profile 先只做 0x0B 电量，未加充电位。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5602",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "9604",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "9605",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0E A5 0B 01 01",
      "out_len": 64,
      "in_len": 64
    },
    "response": {
      "min_length": 6,
      "status": {
        "offset": 2,
        "ok_values": [
          11
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 20,
        "scale": 5,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "powercolor-am10": {
    "schema_version": 1,
    "label": "撼讯 PowerColor ALPHYN AM10 鼠标",
    "keywords": "PowerColor 撼讯 ALPHYN AM10 5036 鼠标",
    "vendor": "撼讯 PowerColor",
    "notes": "来源 HaloBattery PowerColorAm10Provider.cs（#792 官方 Keystone 抓包）：2DBF:5036 接收器，FF00:0001（接口 2）65B 输出/64B 输入；只读 OUT 00 C0 0A + 零 → 回包 C0 0A 09 ..（[5] 电量、[6] 充电 0/1、[8..9] mV 小端）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "2DBF",
        "pid": "5036",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 C0 0A",
      "out_len": 65,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          192
        ],
        [
          1,
          10
        ],
        [
          2,
          9
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "sony-inzone-mouse-a": {
    "schema_version": 1,
    "label": "索尼 Sony INZONE Mouse-A 鼠标",
    "keywords": "Sony 索尼 INZONE Mouse-A MSE-G500 0FAE 0FAF 鼠标",
    "vendor": "索尼 Sony",
    "notes": "来源 HaloBattery SonyInzoneMouseProvider.cs（HAK5t0n/inzone-mac，MIT，仅取协议事实）：054C:0FAF 2.4G 接收器（FF90:FF00）/ 054C:0FAE 有线（FF00:0001），接口 2，65B 无编号报告，[1]=A0 [2]=cmd：GET 04 读电量档 0..3（15/40/65/90%）、GET 09 读充电 1=充电；通知 99 03/02 同值。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0FAF",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0FAE",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 A0 04",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 1,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hyperx-haste2-s": {
    "schema_version": 1,
    "label": "极度未知 HyperX Pulsefire Haste 2 S 鼠标",
    "keywords": "HyperX 极度未知 Pulsefire Haste 2 S 0BB8 0AB8 鼠标",
    "vendor": "极度未知 HyperX",
    "notes": "来源 HaloBattery hyperx_ngenuity.json 与 OpenMouse hyperx-pulsefire-haste-2-s.md（仅取协议事实）：03F0:0BB8 接收器 / 03F0:0AB8 有线，FF90:FF00 厂商集合 64B，NGENUITY 通用 52 01 链路 / 50 02 电量（回包 51 02 LL CC TT mV）；有线 52 01 回 0，只查电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0BB8",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0AB8",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0xFF00",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "50 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": 80,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          81
        ],
        [
          1,
          2
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "corsair-slipstream-v2": {
    "schema_version": 1,
    "label": "海盗船 Corsair 无线键盘 / 鼠标",
    "keywords": "Corsair 海盗船 Slipstream v2 2B1B 2B42 2B43 VANGUARD 96 99 AIR NIGHTSWORD V2 2B0F 2B21 2B1C SABRE v3 PRO 键盘 鼠标",
    "vendor": "海盗船 Corsair",
    "notes": "来源 HaloBattery CorsairProvider.Protocol.cs/Bragi.cs（#729，OpenLinkHub slipstreamV2，仅取协议事实）与 battery-hub 2.1.4（table.js）：1B1C:2B1B 通用 v2 接收器（端点 1）与 2B0F VANGUARD 96 / 2B21 VANGUARD 99 AIR / 2B1C NIGHTSWORD V2（端点 0，有线）、2B42 SABRE v3 PRO 接收器（端点 1，513B 请求）、2B43 SABRE v3 PRO 有线（端点 0，65B），FF42:0001；帧 00 endpoint 01 01 02 prop …，回包 endpoint .. 01 02 status data…；prop 0F 电量（十分之一%，u16，10..1000）、prop 10 充电（1 充 / 2·3 否）、prop 12 产品 PID。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B1B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B0F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B21",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B1C",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B42",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B43",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF42",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 01 01 01 02 0F",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 6,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "ajazz-ak820-pro-qmk": {
    "schema_version": 1,
    "label": "黑爵 AJAZZ AK820 Pro 键盘（Jackrabbit QMK 固件）",
    "keywords": "AJAZZ 黑爵 AK820 Pro Jackrabbit QMK RAW81 FDFD 键盘",
    "vendor": "黑爵 AJAZZ",
    "notes": "来源 battery-hub table.js（#307，Jackrabbit QMK 固件实机 51%）：0C45:FDFD 2.4G 接收器，接口 3 FF60:0061 33B；只读 RAW81 v2 包 C6 <session> <seq> <crc16/CCITT hi lo> <mask> <25B cmd^mask>（cmd 07 13 02），回包 07 13 02 … [6]bit3 无电量、[24..25] 千分比、[5] 百分比、[30] 2=充电。原厂固件不应答（回 20 01 00 0），留给添加窗候选。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FDFD",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 C6 01 00 00 00 00 00",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 31,
      "markers": [
        [
          0,
          7
        ],
        [
          1,
          19
        ],
        [
          2,
          2
        ]
      ],
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 30,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 400,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "logitech-pro-x2-lightspeed": {
    "schema_version": 1,
    "label": "罗技 Logitech G PRO X 2 LIGHTSPEED 耳机",
    "keywords": "Logitech 罗技 G PRO X 2 LIGHTSPEED 0AF7 Centurion FFA0 耳机",
    "vendor": "罗技 Logitech",
    "notes": "来源 krisgfx9 logitech_centurion.cpp / HaloBattery logitech_centurion.py（HeadsetControl Centurion legacy）：046D:0AF7，FFA0:0001 64B，固定 legacy 读 51 08 00 03 1A 00 03 00 04 0A；回包 [0]=51 [1]=0B [8]=04，[10] 电量 1..100、[12]==02 充电。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0AF7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "51 08 00 03 1A 00 03 00 04 0A",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          81
        ],
        [
          1,
          11
        ],
        [
          8,
          4
        ]
      ],
      "level": {
        "offset": 10,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "ichip-keyboard": {
    "schema_version": 1,
    "label": "MageGee / Yunzii 2.4G 键盘",
    "keywords": "I-CHIP Yunzii B87 MageGee 056D C077 键盘",
    "vendor": "I-CHIP",
    "notes": "来源 krisgfx9 ichip_keyboard.cpp / jordan-lee-code/yunzii-applet battery_reader.py：056D:C077，iface1 FF00:0001 64B，只读 0A 05；回包 [0]=0A [1]=05、[14] 电量 1..100。接收器缓存上次电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "056D",
        "pid": "C077",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0A 05",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 15,
      "markers": [
        [
          0,
          10
        ],
        [
          1,
          5
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "semico-keyboard": {
    "schema_version": 1,
    "label": "Semico 方案 2.4G 无线设备（AA 55 CC 33 0E）",
    "keywords": "Semico Attack Shark X98 AJAZZ AK820 Max Plus MSI VERSA 300 Lenovo MK9 Pro 键盘 鼠标",
    "vendor": "Semico 方案",
    "notes": "来源 krisgfx9 semico.cpp / known_receivers.cpp（AA 55 CC 33 0E）：1A2C:8FFF/A034/A036、A047/8FF0、0DB0:CBE2（MSI VERSA 300 WIRELESS）、17EF:61E7（Lenovo MK9 Pro），FF02:0002 65B write_read，请求 00 AA 55 CC 33 0E；回包 [6] 电量 0..100、[7] 状态 1..3 在线 / 0 离线（状态不用于充电判断）。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "A047",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "8FF0",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "CBE2",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "61E7",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "interface": 0,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 55 CC 33 0E",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "status": {
        "offset": 7,
        "ok_values": [
          1,
          2,
          3
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "sonix-keyboard-65b": {
    "schema_version": 1,
    "label": "多品牌 2.4G 键盘（狼蛛 / WEIKAV 等）",
    "keywords": "SONiX WEIKAV NUT75 NUT87 NUT21 NUT108 VEGA108 AULA F87S 0C45 FEF9 FEFA 键盘",
    "vendor": "SONiX 方案",
    "notes": "来源 krisgfx9 sonix.cpp Is65Byte：0C45:FEF9（AULA F87S / WEIKAV NUT75 / NUT87 / VEGA108）、0C45:FEFA（WEIKAV NUT21 / GS3108T），FF60:0061 65B 报告，载荷同 33B SONiX 帧 00 20 01 … 21；回包 [1]=0x20 状态、[4] 电量 1..100。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEF9",
        "wired_pid": ""
      },
      {
        "vid": "0C45",
        "pid": "FEFA",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 20 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 21",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "status": {
        "offset": 1,
        "ok_values": [
          32
        ]
      },
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "machenike-l7": {
    "schema_version": 1,
    "label": "机械师 MACHENIKE L7 Arctic / L7 Mix 鼠标",
    "keywords": "Machenike 机械师 L7 Arctic L7 Mix 248A FF4C FF4E 鼠标",
    "vendor": "机械师 MACHENIKE",
    "notes": "来源 krisgfx9 machenike.cpp（docs/machenike.md）：248A:FF4C 2.4G 接收器 / 248A:FF4E USB 线，usage 0x008C:0001，Feature 51 06 21B；回包 [0]=51 [1]=06 [4..7]=8A 24 4E FF（厂商 248A）、[11] 电量、[12]==1 充电，[10]&7 链路模式。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF4C",
        "wired_pid": ""
      },
      {
        "vid": "248A",
        "pid": "FF4E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x008C",
      "usage": "0x0001",
      "feature_len": 1001,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "access": "zero",
      "read_matching": true,
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "51 06 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 30
        },
        {
          "action": "get_feature",
          "payload_hex": "51",
          "in_len": 21,
          "expect": [
            [
              0,
              81
            ],
            [
              1,
              6
            ],
            [
              4,
              138
            ],
            [
              5,
              36
            ],
            [
              6,
              78
            ],
            [
              7,
              255
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 13,
      "markers": [
        [
          0,
          81
        ],
        [
          1,
          6
        ],
        [
          4,
          138
        ],
        [
          5,
          36
        ],
        [
          6,
          78
        ],
        [
          7,
          255
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "evision-mouse": {
    "schema_version": 1,
    "label": "Evision 方案 2.4G 无线鼠标（04 id 1A 02）",
    "keywords": "Evision 无线鼠标 04 1A 02 HUAWEI CD26 SE AULA X9 Ultra",
    "vendor": "Evision 方案",
    "notes": "来源 krisgfx9 known_receivers.cpp / redragon_evision.cpp：FF1C:0092 64B，请求 04 <id lo> <id hi> 1A 02（固定 id E5 FF），回包 [7]=0、[8] 电量 1..100、[9] 充电 1/2。覆盖 12D1:10D1 HUAWEI CD26 SE、320F:22B6 AULA X9 Ultra、3662:0002。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10D1",
        "wired_pid": ""
      },
      {
        "vid": "320F",
        "pid": "22B6",
        "wired_pid": ""
      },
      {
        "vid": "3662",
        "pid": "0002",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 E5 FF 1A 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "status": {
        "offset": 7,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-keyboard": {
    "schema_version": 1,
    "label": "华硕 ROG 键盘（直连/接收器 00 12 01）",
    "keywords": "ASUS ROG 华硕 键盘 Azoth 夜魔 Azoth 96 HE Extreme Extreme SE Azoth X Strix Scope II 96 RX TKL Claymore II Scope NX 1A83 1C10 1B3F 1CEF 1C24 1AAE 1B78 1A07 196B 19F8 1DA2",
    "vendor": "华硕 ROG",
    "notes": "来源 krisgfx9 rog.cpp、HaloBattery AsusProvider.DirectKeyboards（G-Helper / qu1ncky BatteryTray）、ferloom rog_azoth、MyFinder asus_rog_keyboard/asus_azoth：0B05 ROG 键盘自带的 2.4G 接收器/有线在 FF00:0001 无编号 65B 上发 00 12 01；回包 12 01 回显后电量 offset 6（带 report id 计数，Falchion 系另见 asus-rog-keyboard-falchion 的 offset 11），charging offset 9 == 1。包含 Azoth 1A83/1A85、Azoth 96 HE 1C10（及 OMNI 配对 ID 1C12/1EC3）、Azoth Extreme 1B3F/1B42、Azoth Extreme SE 1CEF/1CF1、Azoth X 1C24/1C25、Strix Scope II 96 1AAE/1AB0、RX 1B78/1B7A、Strix Scope RX TKL 1A07、Claymore II 196B、Strix Scope NX Wireless Deluxe 19F8、Azoth Extreme Edition 20 1DA2/1DA4。只读查询，不含任何设置命令。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A83",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A85",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C10",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C12",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1EC3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B42",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B3F",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CF1",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CEF",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C25",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1C24",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AB0",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AAE",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B7A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B78",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A07",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "196B",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "19F8",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1DA4",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1DA2",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 12 01",
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          1,
          18
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "glorious-model-i2-passive": {
    "schema_version": 1,
    "label": "Glorious Model I 2 / O 2 / D 2 Wireless 鼠标（被动 06 FB）",
    "keywords": "Glorious Model I 2 Model O 2 Model D 2 Wireless 鼠标 被动",
    "vendor": "奥丁（俗称）Glorious",
    "notes": "来源 krisgfx9 glorious_model_i2.cpp / HaloBattery #883：093A:821D Model I 2、822D/822A Model O 2、824D Model D 2、826D Model O 2 Mini Wireless；FF00:FF00 interface 1 被动 input report 6：06 FB <percent> <toggle>；byte3 不是充电位，仅取 [2] 电量。线缆 093A:821A 仅做在位检测：在位显示充电 + 上次电量；拔线直到新 06 FB 帧前显示未知，390s 无新帧隐藏；墙充 PC 不可见 821A 时按无线（90s 新鲜、390s 隐藏）。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "821D",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "822D",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "822A",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "824D",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "826D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0xFF00",
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 8
    },
    "passive": {
      "stale_after_s": 90,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          251
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "aula-hero68-xs": {
    "schema_version": 1,
    "label": "狼蛛 AULA HERO 68 XS 键盘（有线）",
    "keywords": "AULA HERO 68 XS 键盘 372E 103E",
    "vendor": "狼蛛 AULA",
    "notes": "来源 HaloBattery / OpenMouse keyboard-protocol：372E:103E HERO 68 XS 有线，FF60:0061 interface 2 64B；请求 09 87 00 00 01 00 00…（末字节 6E = FF − 前 63 字节和）；回包 09 87 00 00 01 00 02 <level> <flags>，[7] 电量 1..100、[8] 高 4 位充电。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "103E",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "09 87 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 6E",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          9
        ],
        [
          1,
          135
        ],
        [
          2,
          0
        ],
        [
          3,
          0
        ],
        [
          4,
          1
        ],
        [
          5,
          0
        ],
        [
          6,
          2
        ]
      ],
      "level": {
        "offset": 7,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 8,
        "nonzero": true,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "mchose-inverted-ff01": {
    "schema_version": 1,
    "label": "迈从 MCHOSE 无线鼠标（反码 Feature FF01:0001）",
    "keywords": "MCHOSE 迈从 反码 Feature FF01 有线 A7X Ultra A5 V2 Ultra A7 V2 Ultra+ AX5 V2",
    "vendor": "迈从 MCHOSE",
    "notes": "来源 krisgfx9 mchose.cpp 与 battery-hub 2.1.4（mchose-mouse.js）：3837:4010 AX5 V2 / 4011 A7X Ultra（有线）/ 4021 A7 V2 Ultra+、41E4:1102 A5 V2 Ultra（有线）与 3837:1009 A7X Ultra 接收器；FF01:0001 Feature ≥65B，report 0x12 优先、0x11 回退（请求 12/11 F9 FF…，整包取反回包）：取反后 [1]=0x06 命令回显、[2..4]=配对 VID LE（3837 或 41E4）、[11]=电量 1..100、[12] 充电非零；payload 全零为休眠/无鼠标。0 电量视为离线。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4010",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4011",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4021",
        "wired_pid": ""
      },
      {
        "vid": "41E4",
        "pid": "1102",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "1009",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "12 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
      "out_len": 65,
      "in_len": 65,
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "12 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
          "wait_ms": 80,
          "optional": true
        },
        {
          "action": "get_feature",
          "payload_hex": "12",
          "in_len": 65,
          "wait_ms": 0,
          "expect": [
            [
              1,
              249
            ]
          ],
          "optional": true
        },
        {
          "action": "set_feature",
          "payload_hex": "11 F9 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF",
          "wait_ms": 80,
          "when": "level_missing",
          "optional": true
        },
        {
          "action": "get_feature",
          "payload_hex": "11",
          "in_len": 65,
          "wait_ms": 0,
          "when": "level_missing",
          "optional": true
        }
      ]
    },
    "response": {
      "min_length": 13,
      "transform": "invert",
      "markers": [
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 12,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "jabra-gnp-headset": {
    "schema_version": 1,
    "label": "Jabra GN Protocol 耳机（04/08 双地址）",
    "keywords": "Jabra 捷波朗 GNP 有线 USB 双地址 Evolve2 65 Flex Evolve3 75 2517 2519 2546 2548",
    "vendor": "Jabra",
    "notes": "来源 BrimDeck Brands/Jabra.cs（Apache-2.0，协议事实转引自 HaloBattery MIT / HeadsetControl GPL）：Jabra GNP，FF00 usage 1 或 5，输入/输出 >=64B，report 05 64B；请求 05 <to> 00 20 46 12 02（to=04 接收器后耳机、08 USB 直连；2519 先 08 后 04，其余先 04 后 08，单次超时约 800ms）；应答 05 00 <from> 20 <0xC0|len> 12 02 <flags> <percent>，[7] bit0 充电、[8] 1..=100 电量；group 0xFE 为拒绝，来自 04 的 F3 表示耳机离线/休眠（asleep），F5 表示该地址无设备（尝试另一地址）。覆盖 0B0E:2517/2519/2546/2548。只读。VXE 侧未实机验证（未实测）。",
    "known_ids": [
      {
        "vid": "0B0E",
        "pid": "2517",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2519",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2546",
        "wired_pid": ""
      },
      {
        "vid": "0B0E",
        "pid": "2548",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "05 08 00 20 46 12 02",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          5
        ],
        [
          1,
          0
        ],
        [
          3,
          32
        ],
        [
          5,
          18
        ],
        [
          6,
          2
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true,
        "mask": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 800,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "rongyuan-mouse": {
    "schema_version": 1,
    "label": "容源 Rongyuan 2.4G 接收器鼠标槽（F7 查询）",
    "keywords": "Rongyuan 容源 2.4G 鼠标 VK M5 EVO 374A A334",
    "vendor": "容源 Rongyuan",
    "notes": "来源 wushuai0802 myfinder / krisgfx9 rongyuan.cpp：接收器 FFFF:0002 iface2 Feature 65B 00 F7；回包 [0]=0、[2]=键盘电量、[3]=鼠标电量、[4]=键盘离线、[5]=鼠标离线。本 profile 取鼠标槽（[5]==0，[3] 电量）。覆盖 374A:A334 Valkyrie VK M5 EVO。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A334",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "interface": 2,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          0
        ],
        [
          5,
          0
        ]
      ],
      "level": {
        "offset": 3,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "motospeed-realtek": {
    "schema_version": 1,
    "label": "Motospeed / Realtek ODM 2.4G 鼠标（B5 06）",
    "keywords": "Motospeed Realtek ODM 0BDA FFE6 FFE7 FFF2 L7 Mix 8K AGM535R",
    "vendor": "其他",
    "notes": "来源 krisgfx9 misc_mice.cpp：0BDA FFE6/FFE7/FFF2，iface4，输出 B5 06，回包 [0]=B4，[20] 低 7 位电量、bit7 充电（FFE6/FFE7 另要求 1..100）。只读。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0BDA",
        "pid": "FFE6",
        "wired_pid": ""
      },
      {
        "vid": "0BDA",
        "pid": "FFE7",
        "wired_pid": ""
      },
      {
        "vid": "0BDA",
        "pid": "FFF2",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "interface": 4,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B5 06",
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-keyboard-falchion": {
    "schema_version": 1,
    "label": "华硕 ROG Falchion 系键盘（直连/接收器，电量 [11]）",
    "vendor": "华硕 ROG",
    "keywords": "ASUS ROG 华硕 Falchion 魔导士 Falchion RX Low Profile 键盘 193C 193E 1B04 1B06",
    "notes": "来源 HaloBattery AsusProvider.DirectKeyboards/FalchionKeyboards（G-Helper、qu1ncky/BatteryTray）、krisgfx9 rog.cpp、ferloom rog_azoth：0B05:193E/193C（Falchion）、1B04（Falchion RX Low Profile）与 1B06（Omni 配对 ID）；FF00:0001 无编号 65B 发 00 12 01，回包 12 01 回显后电量 offset 11（带 report id 计数；byte 6 在初代 Falchion 是 0..10 档位），charging offset 9 == 1。只读查询。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "193E",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "193C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B04",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B06",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 12 01",
      "read_matching": true
    },
    "response": {
      "min_length": 12,
      "markers": [
        [
          1,
          18
        ],
        [
          2,
          1
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-mouse-quarter": {
    "schema_version": 1,
    "label": "华硕 ROG 老款 0..4 档无线鼠标（00 12 07 ×25）",
    "vendor": "华硕 ROG",
    "keywords": "ASUS ROG 华硕 Chakram 魔刃 Keris 刃 Pugio Strix Impact II Gladius II 无线鼠标 18E5 18E3 1960 195E 1A59 1A57 1908 1906 1949 1947 18A0",
    "notes": "来源 HaloBattery AsusProvider Known（G-Helper / BatteryTray）、krisgfx9 rog.cpp：0B05:18E3/18E5 Chakram、195E/1960 Keris Wireless、1A57/1A59 Keris Wireless EVA、1906/1908 Pugio II、1947/1949 Strix Impact II Wireless、18A0 Gladius II Wireless（接口 2）；FF01 私有集合 00 12 07，回包 12 07 回显后电量 [5] 为 0..4 档（×25%），充电 [10] != 0。只读查询。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18E5",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "18E3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1960",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "195E",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A59",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A57",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1908",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1906",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1949",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1947",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "18A0",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 12 07",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 7,
      "status": {
        "offset": 1,
        "ok_values": [
          18
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 4,
        "scale": 25,
        "add": 0
      },
      "charging": {
        "offset": 10,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "asus-rog-strix-carry": {
    "schema_version": 1,
    "label": "华硕 ROG Strix Carry 无线鼠标（AA 电池，电量 [7] 档位）",
    "vendor": "华硕 ROG",
    "keywords": "ASUS ROG 华硕 Strix Carry 无线鼠标 18B4 AA",
    "notes": "来源 HaloBattery AsusProvider Protocol（qu1ncky/BatteryTray asus.rs @0d0cb99，读自 G-Helper/OpenRGB 检测表）：0B05:18B4 在接口 1 的 FF01 集合发 00 12 07；回包 12 07 回显后第 6 字节（含 report id 时 offset 7）为 0..4 档（×25%），AA 电池，无充电位。只读查询。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18B4",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF01",
      "usage": null,
      "interface": 1,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 12 07",
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          1,
          18
        ],
        [
          2,
          7
        ]
      ],
      "status": {
        "offset": 1,
        "ok_values": [
          18
        ]
      },
      "level": {
        "offset": 7,
        "encoding": "u8",
        "min": 0,
        "max": 4,
        "scale": 25,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "sony-pulse-explore": {
    "schema_version": 1,
    "label": "索尼 Sony PULSE Explore 耳机（PlayStation Link 接收器 / USB 充电盒）",
    "keywords": "Sony 索尼 PULSE Explore 耳机 054C 0ECC 0ED0 PlayStation Link USB 充电盒",
    "vendor": "索尼 Sony",
    "notes": "来源 BrimDeck SonyPulse.cs / FerrisPulse PulseExplore.cs 与 docs/PULSE_EXPLORE.md（GPL，仅取协议事实）：054C:0ECC PlayStation Link 接收器（FF01:0020，Feature/Input 64B，无 Output，FeatureGet 报告 B0）与 054C:0ED0 USB 充电盒（FF13:0001，Feature/Input 64B、Output 62B，产品串 \"PULSE Explore\"，FeatureGet 报告 B0）。报告头 B0 50 01（[0..2]）、11（[29]），[30]=00 无线 / 01 盒；无线 [39]&1 为已连接、[56]&0x10/0x20 为左/右在线，均离线判休眠；盒用 [56] bit4/5 表示左右在盒，均不在盒判休眠。左右档位在 [55] 低/高 4 位（0..15），百分比 (step*100+7)/15，最低在线档位为 0 时拒绝；无线充电恒为 false，USB 盒取盒内较低值且 <100 判充电中；盒自身电量不在报告中。只读 FeatureGet，不写设备。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0ECC",
        "wired_pid": ""
      },
      {
        "vid": "054C",
        "pid": "0ED0",
        "wired_pid": ""
      }
    ],
    "match": {
      "ignore_usage_page": true,
      "usage": null,
      "feature_len": 64,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "B0",
      "out_len": 64,
      "in_len": 64,
      "report_id": 176,
      "read_matching": true,
      "access": "zero"
    },
    "response": {
      "min_length": 64,
      "markers": [
        [
          0,
          176
        ],
        [
          1,
          80
        ],
        [
          2,
          1
        ],
        [
          29,
          17
        ]
      ],
      "level": {
        "offset": 55,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "sony-inzone-buds": {
    "schema_version": 1,
    "label": "索尼 Sony INZONE Buds 耳机",
    "keywords": "Sony 索尼 INZONE Buds 耳机 054C 0EC2 2.4G",
    "vendor": "索尼 Sony",
    "notes": "来源 BrimDeck SonyInzone.cs 与 kinako19/inzone-buds-battery-tray、orkun-soylu/inzone-buds-gnome（AGPL，仅取协议事实）：054C:0EC2，FF04:0001，Output/Input ≥64B，report 02。发送 HCI GET：02 0C 01 00 FC 08 96 C3 41 04 01 02 00 <bytes[6..=12] 之和>（transaction=2，和为 0xA1，补零至输出报告长度）。应答校验：r[0]=02、r[2]=04、r[3]=FF、r[5]=00、r[6]=96、r[7]=C3、r[8] 高 4 位=1、len=r[1]≥18 且 len+1<r.len、sum(r[5..=len])==r[len+1]、r[9]=04、r[10]∈{10,A0}、r[11]=02、r[12]=00；随后三对 [13]充电/[14]电量（左）、[15]/[16]（右）、[17]/[18]（盒），0xFF 为不可用，其它 >100 拒绝。左右都不可用判休眠；取在线左右较低电量，任一充电则 charging=true。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0EC2",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF04",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 0C 01 00 FC 08 96 C3 41 04 01 02 00 A1",
      "out_len": 64,
      "in_len": 64,
      "report_id": 2,
      "read_matching": true
    },
    "response": {
      "min_length": 20,
      "markers": [
        [
          0,
          2
        ],
        [
          2,
          4
        ],
        [
          3,
          255
        ],
        [
          5,
          0
        ],
        [
          6,
          150
        ],
        [
          7,
          195
        ],
        [
          9,
          4
        ],
        [
          11,
          2
        ],
        [
          12,
          0
        ]
      ],
      "level": {
        "offset": 14,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 13,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}"#;

/// 社区 14：AJAZZ AHUB（自定义读取器 + 363C FFA0:0002 64B 报告 0B/0A）。
const COMMUNITY14_JSON: &str = r#"{
  "ajazz-ahub": {
    "schema_version": 1,
    "label": "黑爵 AJAZZ AHUB 无线鼠标（363C:EDxx/FCxx/EFxx）",
    "vendor": "黑爵 AJAZZ",
    "keywords": "AJAZZ 黑爵 AHUB T520 AJ200 AJ200P AJ200P NL AI MC AJ139 V4 AJ139P AJ159 V3 AJ135 V2 Ultra BOW MB163P 363C ED00 FC08 EF01 鼠标",
    "notes": "来源 BrimDeck AjazzDevices.cs（Apache-2.0，协议事实转引自 #509 接收器实测与 qu1ncky/BatteryTray ajazz_ahub.rs MIT）：363C 的 FFA0:0002 集合，输入 ≥21B / 输出 ≥64B；64B 输出报告 0B：命令 14（仅接收器先问 0B 14）→ 输入 0A 14 <len> <result=0> <awake，0 休眠>；命令 13 → 输入 0A 13 <len> <result=0> … [17]=充电标志(1 充电) [18]=电量(1..100) [20]=1 表示接收器可及鼠标（0 休眠）；线材 PID 不需要 14 门控，直接问 13。AhubModels 覆盖 60 个 PID（T520、AJ200/AJ200P、AJ200P NL AI MC、AJ139 V4、AJ139P、AJ159 V3、AJ135 V2 Ultra、BOW MB163P），不含 ED20 K203 键盘。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "ED01",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED02",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED50",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED51",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED03",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED05",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED06",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED00",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED07",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED08",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC08",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED09",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED0A",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC0A",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED0B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED0C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC0C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED1B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED1C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC1C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED1D",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED1E",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC1E",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED25",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED26",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "FC26",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED52",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED53",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED54",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED55",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED56",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED57",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED58",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED59",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5A",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5D",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5E",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED5F",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED0E",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED0F",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED10",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED11",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED27",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED28",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED29",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED2A",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED21",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED22",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED12",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED13",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED15",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED16",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED17",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED18",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED2B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED2C",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "EF01",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "EF02",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "0B 13",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          10
        ],
        [
          1,
          19
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          0
        ]
      },
      "level": {
        "offset": 18,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 17,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 800,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rk-gcome": {
    "schema_version": 1,
    "label": "Royal Kludge / GravaStar G-COME 2.4G 键盘（55 05 固定偏移 0x20）",
    "vendor": "Royal Kludge",
    "keywords": "RK Royal Kludge GravaStar 重力星球 G-COME K99 R87Pro V2 R98Pro GT R99 T87 T98 Mercury V75 Ultra 19F5 键盘",
    "notes": "来源 BrimDeck RkKeyboard.cs / GravaStar.cs（Apache-2.0，事实转引自 RK 官方网页驱动 drive.rkgaming.com 与重力星球 GS HUB）：19F5 上 G-COME 键盘，0001:0000 65B 无编号报告；RK 驱动只读第一张功能表（0x00..0x3F），用 NuPhy GetFunc 55 05 00 21 01 20 00 00 固定读偏移 0x20 的 1 字节，回包 AA 05 00 sum 01 20 00 00 <value>（低 7 位电量、bit7 充电，校验为 byte4..63 低 8 位和）；不走 NuPhy WH80 的 55 04 GetBase 模式查询，也不先问 0x60/0xA0。RK PID：8F0B（无固定名）、8F1F/8F21/A02C/A043/A045（R99）、8F22/A01C/A049（K99）、A021（R87Pro V2）、A023（T98）、A024（T87）、A042（R98Pro GT）；GravaStar Mercury V75 Ultra FB8E/FB96/FB97/FB98 同帧，GS HUB 也取 0x20 处低 7 位电量/bit7 充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "8F0B",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F1F",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F21",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F22",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A01C",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A021",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A023",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A024",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A02C",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A042",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A043",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A045",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A049",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "FB8E",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "FB96",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "FB97",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "FB98",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 05 00 21 01 20 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          170
        ],
        [
          1,
          5
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 8,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "shinetek-mouse": {
    "schema_version": 1,
    "label": "Shinetek 1A2C 无线鼠标（08 FD / BB AA 99 88 09 FD）",
    "vendor": "Shinetek 方案",
    "keywords": "Shinetek 1A2C Machenike 机械师 M7 Pro M721 鼠标 9015 9016 9018",
    "notes": "来源 BrimDeck Shinetek.cs（Apache-2.0，事实转引自机械师 M7 Pro 1.0.4.3/1.0.4.6 与 M721 1.0.4.1 驱动）：FF02:0002 65B 报告；鼠标状态命令 0xFD：有线输出 00 08 FD 零填充，接收器经共享 1A2C:8FFF 用 00 BB AA 99 88 09 FD；回包同键盘 AA 55 CC 33 <cmd> <percent> <link> <charging>，raw[6] 电量 1..100、raw[7] 链路（1 接收器 / 3 有线 / 0 无设备）、raw[8]=1 充电（鼠标上未实测）。本 profile 覆盖有线 9015/9016/9018 的 08 FD 帧；共享接收器 8FFF 已归 ajazz-ak820-max-plus 键盘 0E 帧，接收器侧鼠标 FD 回退未接入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "9015",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "9016",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "9018",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 08 FD",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          1,
          170
        ],
        [
          2,
          85
        ],
        [
          3,
          204
        ],
        [
          4,
          51
        ]
      ],
      "status": {
        "offset": 7,
        "ok_values": [
          1,
          3
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 8,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "iqunix-itx-pro": {
    "schema_version": 1,
    "label": "IQUNIX ITX Pro 耳机",
    "vendor": "IQUNIX",
    "keywords": "IQUNIX ITX Pro 耳机 3869 60EA 771A",
    "notes": "来源 BrimDeck Iqunix.cs（Apache-2.0，IQUNIX 网页驱动 ez.iqunix.com 反混淆）：3869:60EA 有线 / 771A 2.4G 接收器，FF90:0001，输出报告 0x55 载荷 55 65 01（按报告长度补零）；回包 55 65 <percent> <state>…（至少 8B 含报告 ID），state 03 充电 / 04 满 / 1A 未知休眠，百分数 FE 断开 / FF 接收器超时，回显 55 65 01 00… 拒绝；与 ATK/FIFINE 同帧但按 BrimDeck 校验 echo/1A。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3869",
        "pid": "60EA",
        "wired_pid": ""
      },
      {
        "vid": "3869",
        "pid": "771A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": null,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 8,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          101
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "gravastar-kc": {
    "schema_version": 1,
    "label": "GravaStar S1 / R1 鼠标（Keychron B3 06 状态帧）",
    "vendor": "GravaStar",
    "keywords": "GravaStar 重力星球 S1 S1 Pro R1 鼠标 362D FF08 FF1A FF1C FF1E FF1B FF1D",
    "notes": "来源 BrimDeck GravaStar.cs（Apache-2.0，重力星球 GS HUB）：362D:FF1E S1、FF08/FF1A S1 Pro（接收器 FF1C）、FF1B R1（接收器 FF1D），使用 Keychron Launcher 鼠标状态命令（与 keychron-link-km 同帧）：输出 B3 06，回包 B4 06，[20] 低 7 位电量、bit7 充电（≥21B）；集合不按 usage page 限定（标准集合除外），GS HUB 在接收器先问 B5 03 做链路门控，本 profile 未做门控（直接 B3 06，无鼠标时可能无回包）；FF1C 的 B3 04 未发送。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "FF08",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF1A",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF1C",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF1E",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF1B",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "FF1D",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0000",
      "usage": null,
      "ignore_usage_page": true,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": null,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ],
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "nonzero": true,
        "mask": 128
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "steelseries-arctis7-2018": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Arctis 7 (2018) 耳机",
    "keywords": "SteelSeries Arctis 7 2018 12AD 耳机",
    "vendor": "赛睿 SteelSeries",
    "notes": "来源 battery-hub 2.1.4（table.js，Linux hid-steelseries / HaloBattery）：1038:12AD，FF43:0202 接口 5；先发 06 14 查链路（回 06 14 03 在线；其它应答视为离线；无应答继续），再 06 18 读电量（回 06 18 <level>，0 离线）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12AD",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF43",
      "usage": "0x0202",
      "interface": 5,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "06 18",
      "out_len": 64,
      "in_len": 64,
      "steps": [
        {
          "action": "write",
          "payload_hex": "06 14",
          "optional": true
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              6
            ],
            [
              1,
              20
            ],
            [
              2,
              3
            ]
          ],
          "optional": true,
          "wait_ms": 0
        },
        {
          "action": "write",
          "payload_hex": "06 18"
        },
        {
          "action": "read",
          "expect": [
            [
              0,
              6
            ],
            [
              1,
              24
            ]
          ],
          "wait_ms": 0
        }
      ]
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          6
        ],
        [
          1,
          24
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "steelseries-rival3-wireless": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Rival 3 Wireless 鼠标",
    "keywords": "SteelSeries Rival 3 Wireless 1830 1872 鼠标",
    "vendor": "赛睿 SteelSeries",
    "notes": "来源 battery-hub 2.1.4（table.js，rivalcfg）：1038:1830/1872，接口 3；写读 00 AA 01，应答无命令回显：[0] 1..100 电量、[1] 必须为 0（[0]>100 或 [1]=0xFF 表示接收器无鼠标/离线）、[2] 充电（1830 须 ≤1）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1830",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "1872",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": null,
      "ignore_usage_page": true,
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 2,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "steelseries-rival650-wireless": {
    "schema_version": 1,
    "label": "赛睿 SteelSeries Rival 650 Wireless 鼠标",
    "keywords": "SteelSeries Rival 650 1726 172B 鼠标",
    "vendor": "赛睿 SteelSeries",
    "notes": "来源 battery-hub 2.1.4（table.js，rivalcfg rival650.py）：1038:1726（接口 0）与有线 172B（同协议，静默不判关机）；写读 00 AA 01：[0] 1..100 电量（0/>100/40 FF 视为离线）、[2] 非零充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1726",
        "wired_pid": "172B"
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": null,
      "ignore_usage_page": true,
      "interface": 0,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 2,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 3,
      "pick": "last"
    }
  },
  "skn-qmk-via": {
    "schema_version": 1,
    "label": "SKN / Keychron QMK VIA 键盘（362D:1313 等）",
    "vendor": "SKN",
    "keywords": "SKN 青龙 4.0 青鸟 75 HE JT Ultra 8K 贱驴 A3 HE QMK VIA 362D 1310 1313 1316 1329 132B 150C 键盘",
    "notes": "来源 QMK via.c / Keychron keychron_raw_hid.c 与 362D:1313 诊断实机日志（匿名用户 2026-12-26）：362D:1313（SKN 青龙 4.0）FF60:0061 33/33B 实际为 QMK VIA + Keychron raw HID，VIA get_protocol_version 回 00 01 00 0C、get_layer_count=4、get_keycode(0,0,0)=0x0029；原厂固件无 raw HID 电量命令（0xA4 回 00 FF… 即 VIA id_unhandled），官方网页驱动亦无键盘电量读码。reader 只读发送 00 A4 00…（33B），回包 00 A4 [1] 电量 1..100、[4] 状态 1 充电/2 满电 则可用（适用于刷入 Keychron PR #477 社区 KC_GET_BATTERY 固件）；回 00 FF 时诊断记录原厂固件不支持结论。同批 362D:1310/1316/1329/132B/150C 来源同为 krisgfx9 未验证 SONiX 清单，一并迁移；本 profile 不发送 VIA 写命令。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "1310",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "1313",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "1316",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "1329",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "132B",
        "wired_pid": ""
      },
      {
        "vid": "362D",
        "pid": "150C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 A4",
      "out_len": 33,
      "in_len": 33,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          1,
          164
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "langtu-t87-2g4": {
    "schema_version": 1,
    "label": "狼途 LANGTU T87 2.4G 键盘",
    "vendor": "狼途 Langtu",
    "keywords": "Langtu 狼途 T87 2.4G 键盘 0C45 FEFE",
    "notes": "来源 wushuai0802 myfinder 43ea590 aula_keyboard.py（AGPL-3.0，仅取协议事实；参考 BakulBd/OpenKey MIT，#4000；C 级待实机验证）：0C45:FEFE 精确产品串 Langtu T87-2.4G，MI_03 FF60:0061 双向 33/33B 无编号报告；单发 AA 10 18 00（33B 补零），不重试、不探 0xA0；回包 55 10 18 00 …，电量 [25]（1..100，0 视为休眠/不产生读数），充电未知。同 PID 的 AULA/前行者 X87 使用 00 20 01，由接口 3 + 产品串门控严格隔离。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 18 00",
      "out_len": 33,
      "in_len": 33,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          16
        ],
        [
          2,
          24
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 750,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rapoo-vpr8-dock-passive": {
    "schema_version": 1,
    "label": "雷柏 Rapoo VPR8 RT MASTER 底座",
    "vendor": "雷柏 Rapoo",
    "keywords": "Rapoo 雷柏 VPR8 RT MASTER 底座 145A 鼠标",
    "notes": "来源 wushuai0802 myfinder 43ea590 rapoo.py（AGPL-3.0，仅取协议事实；C 级待实机验证）：24AE:145A，MI_01 FF00:0002 被动 Input Report 07 恰 19B；零写入。仅接受首数据字节低 4 位为 0 的帧（低 4 位为 2 表示鼠标离开底座）；[8] 电量 0..100、[7] 状态（2/3 充电）。与 24AE 通配的 raptoo-vt-passive 隔离，避免低 4 位过滤影响既有 VT 型号。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "145A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF00",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 19
    },
    "passive": {
      "stale_after_s": 15,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 9,
      "markers": [
        [
          0,
          7
        ]
      ],
      "status": {
        "offset": 7,
        "ok_values": [
          0,
          1,
          2,
          3
        ]
      },
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "when_charging": 2
      }
    }
  },
  "scyrox-8k-eweadn-8k": {
    "schema_version": 1,
    "label": "前行者 EWEADN S9 V2 Master 鼠标",
    "vendor": "前行者 EWEADN",
    "keywords": "EWEADN 前行者 S9 V2 Master 8K 鼠标 3554 F517 Scyrox 电压查表",
    "notes": "来源 wushuai0802 myfinder 43ea590 pulsar.py（AGPL-3.0，仅取协议事实；C 级待实机验证）：前行者 S9 V2 Master 对应 3554:F517 接收器精确产品串 EWEADN 8K，CompX FF02:0002 17B，08 04…49（校验 0x55-sum）；回包 [6] 电量、[7] 非零充电、[8..9] 电压 mV；有电压时按官方 EWEADN Hub 的 VGN Y2 同表 y0(voltage) 换算（充电无 99% 上限），充电未知；同 PID 的 Scyrox 仍走 scyrox-8k 不换算。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F517",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 17,
      "in_len": 17,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      }
    },
    "response": {
      "min_length": 17,
      "exact_length": 17,
      "markers": [
        [
          0,
          8
        ],
        [
          1,
          4
        ]
      ],
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "fl-esports-kb-fb": {
    "schema_version": 1,
    "label": "腹灵 FL-ESPORTS 2.4G 无线键盘（CMK98 / FL980 V2 / FL750）",
    "vendor": "腹灵 FL-ESPORTS",
    "keywords": "腹灵 FL-ESPORTS CMK98 CMK98 Pro FL980 V2 FL980 V2 Pro FL750 键盘 05AC 024F",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：官方 F.L_setup_2.1.101（RongYuan IoT 驱动）实证，05AC:024F，UP=0001:0006 MI_00 Feature 65B；先 00 FD 确认接收器，回包 [0]=00 [1]=AA [2]=55，再 00 FB 读电量；回包 [0]=00、[1]<=1、[3]<=1、[4]<=1，[3]=1 为休眠，[2] 为 0..100 电量，[2]>100 或 [1]=[2]=[4]=0 拒绝；不解析充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0006",
      "interface": 0,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0,
      "steps": [
        {
          "action": "set_feature",
          "payload_hex": "00 FD 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 40
        },
        {
          "action": "get_feature",
          "in_len": 65,
          "wait_ms": 0,
          "expect": [
            [
              0,
              0
            ],
            [
              1,
              170
            ],
            [
              2,
              85
            ]
          ]
        },
        {
          "action": "set_feature",
          "payload_hex": "00 FB 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
          "wait_ms": 40
        },
        {
          "action": "get_feature",
          "in_len": 65,
          "wait_ms": 0,
          "expect": [
            [
              0,
              0
            ]
          ]
        }
      ]
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          0
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "lenovo-legion-m600": {
    "schema_version": 1,
    "label": "联想拯救者 Legion M600 无线鼠标",
    "vendor": "联想 拯救者",
    "keywords": "联想 Lenovo 拯救者 Legion M600 M600s M600s Qi 鼠标 17EF",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：17EF:60E6（2.4G）/ 60E5（有线），MI_02 UP=0001:0000 65B Output 00 0B；回包 00 0B <mvLE> <pct>…（mv=[2..3]，pct=[4]）或 00 0E … [2]=0 休眠；有线按电压分档估算（60E5/60E6 表），无线直接 [4]；[4]=0 且 mv=0 休眠。不解析充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "60E6",
        "wired_pid": "60E5"
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 0B",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          1,
          11
        ]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "lenovo-legion-m600s": {
    "schema_version": 1,
    "label": "联想拯救者 Legion M600s / M600s Qi 无线鼠标",
    "vendor": "联想 拯救者",
    "keywords": "联想 Lenovo 拯救者 Legion M600 M600s M600s Qi 鼠标 17EF",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：17EF:6135/6140（M600s）、6138/6141（M600s Qi）2.4G 与 6133/6136 有线，MI_02 UP=0001:0000 65B Output 00 0B；回包 00 0B <mvLE> <pct>… 或 00 0E … [2]=0 休眠；有线按电压分档估算（其余 PID 表），无线直接 [4]。不解析充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "6135",
        "wired_pid": "6133"
      },
      {
        "vid": "17EF",
        "pid": "6140",
        "wired_pid": ""
      },
      {
        "vid": "17EF",
        "pid": "6138",
        "wired_pid": "6136"
      },
      {
        "vid": "17EF",
        "pid": "6141",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x0001",
      "usage": "0x0000",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 0B",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          1,
          11
        ]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "lingbao-m9-passive": {
    "schema_version": 1,
    "label": "凌豹 LEOBOG M9 / M9 Pro 鼠标（被动 0x09）",
    "vendor": "凌豹 LEOBOG",
    "keywords": "凌豹 LEOBOG Lingbao M9 M9 Pro 鼠标 379A 0CF0 0CEF 248A 5B4A 5B49 093A 522C 622C",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：官方 LINGBAO.exe 1.0.1 / GamingMouse-2862 实证，33B Input Report 0x09 被动监听（FF05 usage 1 或 4）：[1] bit7 充电、低 7 位电量，[2]=(dpi<<4)|rate 且 dpi<6、rate<=6；379A:0CF0/0CEF、248A:5B4A/5B49 与 Cosmic Byte/他牌共用 PID，093A:522C/622C 需产品串 LINGBAO。零写入。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0CF0",
        "wired_pid": "0CEF"
      },
      {
        "vid": "248A",
        "pid": "5B4A",
        "wired_pid": "5B49"
      },
      {
        "vid": "093A",
        "pid": "522C",
        "wired_pid": "622C"
      }
    ],
    "match": {
      "usage_page": "0xFF05",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "passive",
      "in_len": 33
    },
    "passive": {
      "stale_after_s": 60,
      "initial_wait_ms": 2500
    },
    "response": {
      "min_length": 3,
      "markers": [
        [
          0,
          9
        ]
      ],
      "level": {
        "offset": 1,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 1,
        "mask": 128,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 2500,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "zd-ultimate-legend": {
    "schema_version": 1,
    "label": "致动 ZD 终极传奇 手柄（USB 有线）",
    "vendor": "致动 ZD",
    "keywords": "致动 ZD 终极传奇 Ultimate Legend 手柄 413D 2104",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：413D:2104，MI_02 FF7A:0001 65B Output，请求 00 10 55 AA 50 01；回包 00 30 55 AA D0 01 … [11] 电量 0..100；仅 USB 有线。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "413D",
        "pid": "2104",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF7A",
      "usage": "0x0001",
      "interface": 2,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 10 55 AA 50 01",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 12,
      "markers": [
        [
          0,
          0
        ],
        [
          1,
          48
        ],
        [
          2,
          85
        ],
        [
          3,
          170
        ],
        [
          4,
          208
        ],
        [
          5,
          1
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "beitong-kp40a": {
    "schema_version": 1,
    "label": "北通 BETOP KP40A / KP40B 手柄",
    "vendor": "北通 BETOP",
    "keywords": "北通 BETOP 鲲鹏 40 KP40D KP40 KP40A KP40B 手柄 20BC",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 🧪 协议已内置待真机复测）：iControl kp40b* 批次（20BC:5146/5145、5155/5154、515E/515D、516A/5169），00FF:0003 64B Output 02 AD + 62×08（SetHidWriteEnc，高半字节查表反编码 + bit3 翻转）；回包 02 AD 后 [2] 编码电量、[4] 编码充电（1 充电），非法值拒绝。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5146",
        "wired_pid": "5145"
      },
      {
        "vid": "20BC",
        "pid": "5155",
        "wired_pid": "5154"
      },
      {
        "vid": "20BC",
        "pid": "515E",
        "wired_pid": "515D"
      },
      {
        "vid": "20BC",
        "pid": "516A",
        "wired_pid": "5169"
      }
    ],
    "match": {
      "usage_page": "0x00FF",
      "usage": "0x0003",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 AD 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08 08",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          173
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "jamesdonkey-rsr5s": {
    "schema_version": 1,
    "label": "贱驴 JamesDonkey RSR5S 鼠标",
    "vendor": "贱驴 JamesDonkey",
    "keywords": "贱驴 JamesDonkey RSR5S 鼠标 362D D028 D204",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游 ✅/🧪 2.4G 有社区实测，有线与双模合并待复测）：362D:D028（2.4G）/ D204（有线），MI_04 FFC1:0001 64B；先 B5 03（2.4G 槽位，回 B6 03 [7]=在线）或 B5 02（有线自报 VID:PID，回 B6 02），等待 50ms 后 B3 06 → B4 06，电量 [20] 低 7 位、bit7 充电；未在线或空帧跳过。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D028",
        "wired_pid": "D204"
      }
    ],
    "match": {
      "usage_page": "0xFFC1",
      "usage": "0x0001",
      "interface": 4,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "B3 06",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 21,
      "markers": [
        [
          0,
          180
        ],
        [
          1,
          6
        ]
      ],
      "level": {
        "offset": 20,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0,
        "mask": 127
      },
      "charging": {
        "offset": 20,
        "mask": 128,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "hecate-headset-ff02": {
    "schema_version": 1,
    "label": "漫步者 HECATE G2 MAX Standard / GX07 ULTRA 耳机（FF02 64B）",
    "vendor": "漫步者 HECATE",
    "keywords": "漫步者 HECATE G2 MAX Standard GX07 ULTRA 耳机 35BB A24A A249 A22F",
    "notes": "来源 s0ng1v/Octans c4a451b（GPL-3.0，仅取协议事实；上游协议内置待真机复测）：35BB:A24A（2.4G 0xD0）/ A249（有线 0xE0）为单耳机 D0/E0 35 BB 01 00 cmd 0x00 回包 [6] 电量、[7] 充电（0/1/2）；A22F 为 TWS GX07 ULTRA，回包 [5] 双耳掩码 bit0/bit1，[6]/[7] 低 7 位电量 bit7 充电，取双耳较低电量。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A24A",
        "wired_pid": "A249"
      },
      {
        "vid": "35BB",
        "pid": "A22F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "D0 35 BB 01 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 7,
      "markers": [
        [
          0,
          208
        ],
        [
          1,
          53
        ],
        [
          2,
          187
        ]
      ],
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "mchose-qhw-wired": {
    "schema_version": 1,
    "label": "迈从 MCHOSE G98 V3 / K87 V3 有线键盘（QHW 0x4D）",
    "vendor": "迈从 MCHOSE",
    "keywords": "MCHOSE G98 V3 K87 V3 有线 QHW FF80 2025 2023 键盘",
    "notes": "来源 BrimDeck AjazzDevices.cs（L3866-3950，Apache-2.0）与 myfinder #4230（AGPL-3.0，仅取协议事实）：3837:2025 G98 V3 有线 / 3837:2023 K87 V3 有线，FF80:0001 Report 0x4D 双向 64B；请求 4D 01 03 00 04 09 00 01 0F 补零到 64B，回包 4D 01 03 02 04 09 00 01 <state@8: 0 电池 / 1 充电 / 2 满> <level@9: 0..100>；拒绝请求回显。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "2025",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "2023",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF80",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "4D 01 03 00 04 09 00 01 0F",
      "out_len": 64,
      "in_len": 64,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          77
        ],
        [
          1,
          1
        ],
        [
          2,
          3
        ],
        [
          3,
          2
        ],
        [
          4,
          4
        ],
        [
          5,
          9
        ],
        [
          6,
          0
        ],
        [
          7,
          1
        ]
      ],
      "status": {
        "offset": 8,
        "ok_values": [
          0,
          1,
          2
        ]
      },
      "level": {
        "offset": 9,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 8,
        "when_charging_any": [
          1,
          2
        ]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "aula-v9pro-plus": {
    "schema_version": 1,
    "label": "狼蛛 AULA V9 Pro+ 2.4G 鼠标",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 V9 Pro+ 鼠标 320F 22BA",
    "notes": "来源 myfinder 2.3.0 V9Pro+（C 级，贡献者实机三态 27 次采样 80→82→82 与 [9] 0/1/0）及 vigil-watt aula.md §5：仅 320F:22BA，FF1C:0092 64B，要求产品串 AULA-V9Pro+、接口 1、输入输出均单一报告 04/64B；请求 04 00 00 1A 00 补零；接收器不回显参数字节，电量 [8] 1..100、充电 [9] 0/1。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22BA",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 00 00 1A 00",
      "out_len": 64,
      "in_len": 64,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          4
        ]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "sonix-f99-max": {
    "schema_version": 1,
    "label": "狼蛛 AULA F99 MAX 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 F99 MAX 键盘 05AC 024F",
    "notes": "来源 myfinder 2.3.0 F99 MAX（C 级，AULA HUB 双页 GET_DEVICE_INFO）与 krisgfx9 sonix.cpp（GPL-3.0，仅取协议事实）：仅 05AC:024F、MI_03 FF60:0061、精确产品串 F99 MAX Dongle、33B；查询 00 AA 10 18 00 补零 33B，回包 55 10 18 00 …，电量 [25] 1..100、充电 [26] 1/2（仅 2.4G）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 18 00",
      "out_len": 33,
      "in_len": 33,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          16
        ],
        [
          2,
          24
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 26,
        "when_charging_any": [
          1,
          2
        ]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 750,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "sonix-f87-prov2d": {
    "schema_version": 1,
    "label": "狼蛛 AULA F87 Pro V2D 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 F87 Pro V2D F87ProV2D 键盘 0C45 FEFE",
    "notes": "来源 myfinder 2.3.0 F87ProV2（C 级；参考 BakulBd/OpenKey，MIT）：仅 0C45:FEFE、MI_03 FF60:0061、精确产品串 AULA F87ProV2D Dongle、33B；单发 AA 10 18 00 补零 33B，回包 55 10 18 00 …，电量 [25] 1..100，充电未知；不探 0xA0、不重试。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 3,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 18 00",
      "out_len": 33,
      "in_len": 33,
      "report_id": null,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          16
        ],
        [
          2,
          24
        ],
        [
          3,
          0
        ]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 750,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rongyuan-5026": {
    "schema_version": 1,
    "label": "Veekos Shine 60 / 容源 Rongyuan 2.4G 键盘（3151:5026）",
    "vendor": "容源 Rongyuan",
    "keywords": "Veekos Shine 60 Rongyuan 容源 2.4G 键盘 3151 5026",
    "notes": "来源 myfinder 2.3.0 veekos_shine60 / #4236（AGPL-3.0，仅取协议事实）：3151:5026，MI_02 FFFF:0002 Feature 65B 只读状态页（Feature 读，零写入）；Shine 60 精确产品串布局 [report_id,0,level,100]；通用容源键盘槽 [7]∈{1,3} → 电量[2]（休眠[4] 拒绝）、鼠标槽 [7]==2 → 电量[3]（休眠[5] 拒绝）。充电未知。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5026",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "interface": 2,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_read",
      "payload_hex": "00",
      "out_len": null,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 4,
      "markers": [],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "rongyuan-ext": {
    "schema_version": 1,
    "label": "容源 Rongyuan 2.4G 接收器（扩展 PID / F7 状态页）",
    "vendor": "容源 Rongyuan",
    "keywords": "Rongyuan 容源 2.4G 接收器 扩展 PID F7 键盘 鼠标",
    "notes": "来源 myfinder 2.3.0 rongyuan（AGPL-3.0，仅取协议事实；C 级待实机验证）：68 个新增 VID:PID，FFFF:0002 interface 2 Feature 65B，00 F7 查询；回包 [0]=0、[1]&0xFE=0、[9]&0x01=0；键盘槽 [7]∈{1,3} 电量[2]（休眠[4]==1 拒绝）、鼠标槽 [7]==2 电量[3]（休眠[5]==1 拒绝）；不推断充电。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4007",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5029",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "502D",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5045",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "504E",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5050",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5052",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "505A",
        "wired_pid": ""
      },
      {
        "vid": "3151",
        "pid": "5072",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E0",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E1",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E2",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E6",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E7",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3E8",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3F5",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3F6",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3F7",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3FB",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3FC",
        "wired_pid": ""
      },
      {
        "vid": "342D",
        "pid": "E3FD",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A205",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A217",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A220",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A223",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A226",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A229",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A234",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A237",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A251",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A263",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A268",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A311",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A314",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A319",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A355",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A364",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "0000",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "0002",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "0004",
        "wired_pid": ""
      },
      {
        "vid": "38EE",
        "pid": "0039",
        "wired_pid": ""
      },
      {
        "vid": "347A",
        "pid": "A302",
        "wired_pid": ""
      },
      {
        "vid": "347A",
        "pid": "A305",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "1804",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "1807",
        "wired_pid": ""
      },
      {
        "vid": "38A9",
        "pid": "0002",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "2008",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "4008",
        "wired_pid": ""
      },
      {
        "vid": "25AA",
        "pid": "4018",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "197E",
        "wired_pid": ""
      },
      {
        "vid": "0DB0",
        "pid": "8E9A",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "0376",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "038D",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "03B5",
        "wired_pid": ""
      },
      {
        "vid": "145F",
        "pid": "03B6",
        "wired_pid": ""
      },
      {
        "vid": "14A5",
        "pid": "C045",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "012F",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1A34",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2017",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7000",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7003",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7004",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7005",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7006",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7007",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7008",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "7009",
        "wired_pid": ""
      },
      {
        "vid": "39AB",
        "pid": "9019",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFFF",
      "usage": "0x0002",
      "interface": 2,
      "feature_len": 65,
      "require_pid_hit": false
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 F7 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 10,
      "markers": [
        [
          0,
          0
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "corsair-nxp": {
    "schema_version": 1,
    "label": "海盗船 Corsair K63 Wireless 键盘（NXP 协议）",
    "vendor": "海盗船 Corsair",
    "keywords": "Corsair 海盗船 K63 Wireless 键盘 1B1C 1B50",
    "notes": "来源 battery-hub 2.1.4 corsair-nxp.js 与 ckb-next（nxp_proto.h CMD_GET 0x0e / FIELD_BATTERY 0x50，device.c nxp_get_battery_info）：1B1C:1B50（K63 Wireless USB 接收器），电量在 FFC2 usage 0x0003 collection，写请求到 FFC2 usage 0x0004 或 0x0003；请求 0e 50，Windows 无 report id 时首字节会被吞，先发 65B 00 0E 50 + 62×00，无应答/拒绝再回退 2B 0E 50；应答 len>=6、[0]=0E、[1]=50、[4]=level 1..4、[5]=status 1..3；LEVELS=[0,15,30,50,100]，charging 仅 status==2（1 电池 / 2 充电 / 3 充满）；非法 level/status 丢弃；先读 FFC2:0003 队列已有输入帧，没有则写请求并 100ms 切片轮询最多 2s。Windows 实测接收器拆成两个 HID 实例：MI_00 的 FFC2:0003 collection（输入 64B/无输出）与 MI_01 的 FFC2:0004 collection（65/65/65 可写）；match 只认带 0x0003 应答集合的实例，避免同型号出现两个条目，读取器跨同一物理设备的兄弟接口写 0x0004 再从 0x0003 读回包。上游未实机确认（issue #387，iCUE 同帧抓包；ckb-next NXP 协议）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B50",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFC2",
      "usage": "0x0003",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 0E 50 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 6,
      "markers": [
        [0, 14],
        [1, 80]
      ],
      "level": {
        "offset": 4,
        "encoding": "u8",
        "min": 1,
        "max": 4,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 5,
        "when_charging": 2
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "aula-a700": {
    "schema_version": 1,
    "label": "狼蛛 AULA A700 耳机",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 A700 耳机 38A6 001F",
    "notes": "来源 battery-hub 2.1.4 table.js（issue #519/#520，AULA Hub 2.3.39 C-Media Xear Service battery.rs）：38A6:001F（不抢 38A6:0001 AULA A7 Pro），FF90:0001 64B，请求 55 65 01；回包 55 65 <level> <status>：level [2] 1..100、status [3] 2 电池 / 3 充电 / 4 充满（AULA UI 也算充电）/ 0x1A 断开（level=0 被拒）；对齐 table.js mchoseStatus + AULA 包装（when_charging_any 3/4）；上游未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "001F",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [0, 85]
      ],
      "status": {
        "offset": 1,
        "ok_values": [101]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging_any": [3, 4]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "misiom-aries-pro": {
    "schema_version": 1,
    "label": "Misiom Aries Pro 耳机",
    "vendor": "Misiom",
    "keywords": "Misiom Aries Pro 耳机 39A5 3D21",
    "notes": "来源 battery-hub 2.1.4 table.js（issue #532，O HUB 1.2.2 ariesProBattery.js）：39A5:3D21，FF90:0001 64B，请求 pad([0x55,0x70],64)；回包 len>=3、[0]=0x55、[1]=0x70、[2]∈1..100 → capacity=[2]；无充电/离线位，>100 拒绝；只发这一条，不碰 FF82；上游未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "39A5",
        "pid": "3D21",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF90",
      "usage": "0x0001",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 70 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 3,
      "markers": [
        [0, 85],
        [1, 112]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "vgn-v98pro-v4": {
    "schema_version": 1,
    "label": "VGN V98Pro V4 键盘",
    "vendor": "VGN",
    "keywords": "VGN V98Pro V4 键盘 2.4G 391D 2A03 2A04 2A0A",
    "notes": "来源 battery-hub 2.1.4 table.js（issue #331，VGN HUB BY Tech SDK，myfinder vgn_v4_keyboard.py 仅取协议事实）：391D:2A03（8K）/2A04/2A0A（TIMI），FF60:0061，64B report 9；请求 pad([0x09,0x87,0x00,0x00,0x01,0x00,0x00],64) 且 r[63]=0xFF−(sum(r[0..63])%256)；回包 o=f[0]==0x09?1:0，要求 f[o]=0x87、f[o+1]=0、f[o+3]=1、f[o+4]=0、f[o+5]∈2..56、f[o+6]∈1..100 → capacity=f[o+6]、charging=(f[o+7]&0xF0)!=0；部分 dongle 可能要 SDK 8K 0x66 分帧（未实现，先按表内直查）；上游未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "2A03",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A04",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "2A0A",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "09 87 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true,
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 63,
        "target": 63,
        "endian": "little",
        "out": "base_minus",
        "base": 255,
        "zero_target": false
      }
    },
    "response": {
      "min_length": 8,
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "aula-mini60he-cable": {
    "schema_version": 1,
    "label": "狼蛛 AULA MINI60 HE 键盘（有线）",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA 狼蛛 MINI60 HE MINI60HE 有线 键盘 0C45 8032",
    "notes": "来源 battery-hub 2.1.4 table.js（issue #316；AJAZZ driveall 列 0C45:8032；MyFinder #966 在 0c45:8039 实机同协议）：0C45:8032，FF68 65B 无编号（不碰 FF67）；请求 pad([0x00,0xAA,0x10,0x30,0x00,0x00,0x00,0x01,0x00],65)；回包 len>26、[0]=0x55、[1]=0x10、[3]=0、[4]=0、[25]∈1..100 → capacity=[25]、charging=[26]==1||2；上游 MINI60 HE 未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "8032",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF68",
      "usage": null,
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 AA 10 30 00 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "read_matching": true
    },
    "response": {
      "min_length": 27,
      "markers": [
        [0, 85],
        [1, 16],
        [3, 0],
        [4, 0]
      ],
      "level": {
        "offset": 25,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 26,
        "when_charging_any": [1, 2]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "cherry-xtrfy-k63w": {
    "schema_version": 1,
    "label": "樱桃 CHERRY XTRFY K63W Pro 键盘",
    "vendor": "樱桃 CHERRY",
    "keywords": "CHERRY 樱桃 XTRFY K63W Pro 键盘 046A 0144 0142",
    "notes": "来源 battery-hub 2.1.4 cherry.js（EVision 0xFF1C/0x0092 collection，64B report 4）：046A:0144（UWB 接收器）/ 046A:0142（有线 USB）；帧头 04，bytes 3..63 的 16-bit LE 求和写入 bytes 1..2（与现有 evision-keyboard 的 ~sum 不同，需专用 reader）；无线先 online check pad([0x04,0xAA,0x00,0xAA],64)：回包 len>=9、[0]=0x04、[3]=0xAA，[7]=0 且 [8]=0xFF 在线，[7]∈{0xFF,0xFE} 不支持则继续读电量，[7]=0 但 [8]!=0xFF 视为离线；电量 pad([0x04,0xA0,0x00,0x9A,0x06],64)，回包 len>=10、[0]=0x04、[3]=0x9A、[7]=0、[8]∈1..100、charging=[9]==1，[7]∈{0xFF,0xFE} 回退 pad([0x04,0x20,0x00,0x1A,0x06],64) 解析 [3]=0x1A；[7]=0 但 [8]=0 或 >100 视为离线；有线 0142 跳过在线检查。上游写 046A:0142 已真机验证（Tsuki-07 #564），0144 未确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "0144",
        "wired_pid": "0142"
      }
    ],
    "match": {
      "usage_page": "0xFF1C",
      "usage": "0x0092",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "04 A0 00 9A 06 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 10,
      "markers": [
        [0, 4],
        [3, 154]
      ],
      "level": {
        "offset": 8,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 9,
        "when_charging": 1
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 2000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  }
}"#;

/// 社区 15：2027-01-02 计划 §19 设备增补（AULA F99 非 Pro / MelGeek MADE90 PW /
/// GamePower ULTIMA / G-Wolves 3619 有线 / BETOP KP20 EB / Lunafury TYPE33EVO / 戴灵 G4）。
const COMMUNITY15_JSON: &str = r#"{
  "aula-f99-nonpro": {
    "schema_version": 1,
    "label": "狼蛛 AULA F99 普通版 键盘",
    "vendor": "狼蛛 AULA",
    "keywords": "AULA F99 非 Pro 狼蛛 键盘 0x00A4 164 3554 FA09",
    "notes": "来源 evren-oct/vigil-watt @ 3b63953 docs/hardware/brands/aula.md §1.1–1.2（贡献者 2026-10-29 采集包，30/30 帧校验通过，本机未复测）：3554:FA09 接收器，FF02:0002 / report 0x13 / 进出 20B；与 F99 Pro 同帧，ACK 型号码 0x00A4（164，ACK 13 05 01 … A4 01 / 推送 13 0A），电量 [6]、[7]&0x10 充电。原 aula-f99（model_code 344 / 0x0158）保持不动，本条仅补 164 分流。VXE 侧未实机验证。",
    "model_code": 164,
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x02",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "13 4A 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 5E",
      "read_matching": true,
      "out_len": null,
      "in_len": null,
      "report_id": null
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 19,
        "target": 19,
        "endian": "little",
        "out": "raw",
        "zero_target": false
      },
      "markers": [
        [
          0,
          19
        ],
        [
          1,
          74
        ],
        [
          2,
          1
        ],
        [
          3,
          0
        ],
        [
          4,
          2
        ]
      ],
      "min_length": 20,
      "status": {
        "offset": 4,
        "ok_values": [
          2
        ]
      },
      "level": {
        "offset": 5,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 6,
        "when_charging": 16,
        "mask": 240
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "melgeek-made90-pw": {
    "schema_version": 1,
    "label": "蜜氪 MelGeek MADE90 PW 键盘",
    "vendor": "蜜氪 MelGeek",
    "keywords": "蜜氪 MelGeek MADE90 PW 3854 0303 键盘",
    "notes": "来源 s0ng1v/Octans @ 29a9d58 engine/family_request.c 6469–6477 与 prototable.h（VAR_INDEP_MELGEEK_MADE90，上游标模拟未实机）：3854:0303，FF60:0061，MI_02，report ID 0 / 65B 被动帧；帧头 [0..6]=00 08 08 13 00 01 00，[9]=1、[10]=0x0A，[11]≤100 为电量（[12] 为健康度非电量），不猜充电。只接收不发送。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3854",
        "pid": "0303",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF60",
      "usage": "0x0061",
      "interface": 2,
      "require_pid_hit": true
    },
    "request": {
      "transport": "passive",
      "in_len": 65
    },
    "passive": {
      "stale_after_s": 30,
      "initial_wait_ms": 1500
    },
    "response": {
      "min_length": 65,
      "exact_length": 65,
      "markers": [
        [
          0,
          0
        ],
        [
          1,
          8
        ],
        [
          2,
          8
        ],
        [
          3,
          19
        ],
        [
          4,
          0
        ],
        [
          5,
          1
        ],
        [
          6,
          0
        ],
        [
          9,
          1
        ],
        [
          10,
          10
        ]
      ],
      "level": {
        "offset": 11,
        "encoding": "u8",
        "min": 0,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": null
      }
    },
    "sampling": {
      "attempts": 1,
      "stable_count": 1,
      "request_timeout_ms": 1000,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "gamepower-ultima": {
    "schema_version": 1,
    "label": "GamePower ULTIMA 耳机",
    "vendor": "GamePower",
    "keywords": "GamePower ULTIMA 0600 036C 耳机",
    "notes": "来源 battery-hub @ 3dbfdd4 src/main/hid/drivers/table-audio.js 241–243 与 CHANGELOG 3.0.0（#613，GamePower ULTIMA 软件 v11 / C-Media XearONE）：0600:036C，FF02:0002，64B；写 55 65 01（补零 64B），回包 55 65 <level> <state>…，level [2] 1..100、state [3] 2 电池 / 3 充电 / 4 满 / 0x1A 无电量；回显/全零/非法状态拒绝。上游未实机确认。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "0600",
        "pid": "036C",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": true
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "55 65 01",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          101
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          2,
          3,
          4
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging": 3
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "g-wolves-3619-wired": {
    "schema_version": 1,
    "label": "游狼 G-Wolves Fenrir Pro 8K 鼠标（有线 CompX 17B）",
    "vendor": "游狼 G-Wolves",
    "keywords": "G-Wolves 游狼 Fenrir Pro 8K Wireless Mouse-RS 3619 有线 CompX 17B 鼠标",
    "notes": "来源 wushuai0802/myfinder @ 2194029 engine/providers/gwolves.py 81/86 行（COMPX_WIRED_PIDS）与 topology.py 1079/1118 行、upstream-protocols.md #4885（实机描述符 33E4:3619 MI_01 FF02:0002 i:08=17/o:08=17，无 65B Feature 报告，C 级待实机）及 battery-hub 3.0 kysona.js：有线 CompX 17B 请求 08 04…49（0x55 减字节和）；回包 status[1]=4、电量[6] 1..100、[7] 非零充电、[8..9] 毫伏大端。0 电量/查询回显拒绝；不套用 g-wolves-new 65B Feature。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3619",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "interface": 1,
      "require_pid_hit": true
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49",
      "read_matching": true,
      "out_len": 17,
      "in_len": 17
    },
    "response": {
      "checksum": {
        "algo": "sum8",
        "start": 0,
        "end": 16,
        "target": 16,
        "endian": "little",
        "out": "base_minus",
        "base": 85,
        "zero_target": true
      },
      "min_length": 10,
      "status": {
        "offset": 1,
        "ok_values": [
          4
        ]
      },
      "level": {
        "offset": 6,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 7,
        "nonzero": true
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "betop-kp20-eb": {
    "schema_version": 1,
    "label": "北通 BETOP 鲲鹏 20 EB 手柄",
    "vendor": "北通 BETOP",
    "keywords": "BETOP 北通 鲲鹏 20 EB KP20EB 5191 手柄",
    "notes": "来源 wushuai0802/myfinder @ 2194029 engine/providers/betop.py（20BC:5191 KP20 EB，2026-12-03 实机验证 69%，明文模式；COLLECTIONS=00FF:0003 与 FF00:0003）与 evren-oct/vigil-watt @ 3b63953 docs/hardware/brands/betop.md §1.3/§1.8.1（#166 实测 00FF/0003 收发 64B，report ID 0x02，写 02 15 补零 64B → 02 15 53 00 50 01… = 83% 未充电）：20BC:5191，00FF:0003（native 兼容 FF00:0003），64B；回包 02 15 <level> <00> <state>…，level [2] 1..100、充电=[4]&0x0F 非零。手柄关机仅接收器在位时禁止写入：由 native reader 先做只读 XInput 在线槽位门控（20DD:5191 明确排除）。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5191",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0x00FF",
      "usage": "0x0003",
      "require_pid_hit": true
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "02 15",
      "out_len": 64,
      "in_len": 64,
      "read_matching": true
    },
    "response": {
      "min_length": 5,
      "markers": [
        [
          0,
          2
        ],
        [
          1,
          21
        ]
      ],
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 4,
        "nonzero": true,
        "mask": 15
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  },
  "lunafury-type33evo": {
    "schema_version": 1,
    "label": "Lunafury TYPE33EVO 鼠标",
    "vendor": "Lunafury",
    "keywords": "Lunafury TYPE33EVO TYPE33 TYPE33_54H 373E 0054 0084 鼠标",
    "notes": "来源 wushuai0802/myfinder @ 2194029 engine/providers/lunafury.py（官方 WebHID 驱动静态分析，CONFIRMED_PIDS 0054/0084；#4564/#4647 官方驱动读数与硬件确认）与 battery-hub @ 3dbfdd4 README（373E:0084）：Feature Report 0 共 65B，请求 00 00 00 02 02 00 83 + 58×00；回包带 report ID 0 为 00 A1 .. 02 .. 83 <charge> <level>（charge 0/1，level 1..100），不带 ID 为 64B 同后段；状态 >A1 为需重发，这里按单次 SetFeature→GetFeature 读取并拒绝非法帧。只读，不做 bootloader/DPI/LED。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "373E",
        "pid": "0054",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "0084",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFFA0",
      "usage": null,
      "feature_len": 65,
      "ignore_usage_page": true,
      "require_pid_hit": true
    },
    "request": {
      "transport": "feature_write_read",
      "payload_hex": "00 00 00 02 02 00 83 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
      "out_len": 65,
      "in_len": 65,
      "report_id": 0
    },
    "response": {
      "min_length": 9,
      "any_markers": [
        [
          [
            0,
            0
          ],
          [
            1,
            161
          ],
          [
            4,
            2
          ],
          [
            6,
            131
          ]
        ],
        [
          [
            0,
            161
          ],
          [
            3,
            2
          ],
          [
            5,
            131
          ]
        ]
      ],
      "level": {
        "offset": 0,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0,
        "anchor": {
          "pattern": "83",
          "offset": 2
        }
      },
      "charging": {
        "offset": 0,
        "nonzero": true,
        "anchor": {
          "pattern": "83",
          "offset": 1
        }
      }
    },
    "sampling": {
      "attempts": 2,
      "stable_count": 1,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "last"
    }
  },
  "dailing-g4": {
    "schema_version": 1,
    "label": "戴灵 DaiLing G4 耳机（3654:4255）",
    "vendor": "戴灵 DaiLing",
    "keywords": "戴灵 DaiLing G4 耳机 3654 4255",
    "notes": "来源 ferloom/Wireless-Device-Battery-Monitor src/drivers/headsets_55.rs（GPL-3.0，仅取协议事实）、ferloom#1355 与 issue #26 反馈：3654:4255，FF02:0002，无编号 64B 报告；写 00 55 65 01（前导 0 报告 ID）补零到报告长度，回包 55 65 LL SS…，电量 [2] 1..100、状态 [3] 2 电池 / 3 充电 / 4 满电（100% 充电）/ 0x1A 不在位；请求回显与非法状态拒绝。VXE 侧未实机验证。",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "4255",
        "wired_pid": ""
      }
    ],
    "match": {
      "usage_page": "0xFF02",
      "usage": "0x0002",
      "require_pid_hit": false
    },
    "request": {
      "transport": "write_read",
      "payload_hex": "00 55 65 01",
      "out_len": null,
      "in_len": null,
      "read_matching": true
    },
    "response": {
      "min_length": 4,
      "markers": [
        [
          0,
          85
        ],
        [
          1,
          101
        ]
      ],
      "status": {
        "offset": 3,
        "ok_values": [
          2,
          3,
          4
        ]
      },
      "level": {
        "offset": 2,
        "encoding": "u8",
        "min": 1,
        "max": 100,
        "scale": 1,
        "add": 0
      },
      "charging": {
        "offset": 3,
        "when_charging_any": [
          3,
          4
        ]
      }
    },
    "sampling": {
      "attempts": 3,
      "stable_count": 2,
      "request_timeout_ms": 1200,
      "total_timeout_s": 4.5,
      "pick": "mode_nonzero"
    }
  }
}"#;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Profile {
    pub id: String,
    pub label: String,
    /// 厂家分组（菜单用），缺省"其他"。
    pub vendor: String,
    /// 搜索别名：型号/俗称（如「凌豹 K98」），空格分隔，菜单搜索命中。
    pub keywords: String,
    /// 会话 ACK 型号码（Compx 公版接收器）。同 VID/PID 被多个品牌共用时按它分流；
    /// 读法与分流依据见 vigil-watt `CompxSessionAck`（ACK 第 9/10 字节）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_code: Option<u16>,
    pub schema_version: u32,
    pub source: String,
    pub enabled: bool,
    pub notes: String,
    pub known_ids: Vec<KnownId>,
    /// 被动监听参数；仅 `transport = passive` 时使用。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passive: Option<PassiveRule>,
    /// JSON 里叫 `match`（Rust 关键字），只在本字段名上做 serde 重命名。
    #[serde(rename = "match")]
    pub match_rule: MatchRule,
    pub request: Request,
    pub response: Response,
    pub sampling: Sampling,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownId {
    pub vid: String,
    pub pid: String,
    pub wired_pid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatchRule {
    pub usage_page: u16,
    pub usage: Option<u16>,
    /// 可选 USB 接口号（路径里的 `mi_XX`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<u8>,
    /// 可选 HID 集合号（路径里的 `colXX`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<u8>,
    /// 可选 FeatureReportByteLength 精确门禁（G-Wolves 等按 feature 长度选集合）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_len: Option<u16>,
    /// G-Wolves 这类不按 usage page 匹配的族设为 true。
    pub ignore_usage_page: bool,
    /// 命名遗留：true 时跳过「精确 PID 优先」，直接用同 VID 的所有接口（见 hid 模块）。
    pub require_pid_hit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Request {
    pub transport: Transport,
    pub payload: Vec<u8>,
    pub out_len: Option<u16>,
    pub in_len: Option<u16>,
    pub report_id: Option<u8>,
    /// Opt-in response filtering within one read deadline.
    pub read_matching: bool,
    /// `write_file`（WriteFile）或 `set_output_report`（HidD_SetOutputReport）。
    pub write_mode: WriteMode,
    /// 请求帧整包变换；目前只有 `invert`。
    pub transform: ByteTransform,
    /// 请求帧校验和写入；没有则跳过。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<ChecksumSpec>,
    /// 打开句柄时申请的访问权限；默认读写。
    pub access: Access,
    /// 多步请求序列；非空时按顺序执行，忽略单个 `payload`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Step>>,
}

/// 句柄访问权限。
///
/// 雷蛇鼠标的私有集合拒绝 `GENERIC_READ`，只能零权限打开后调 `HidD_GetFeature`；
/// 默认值保持读写，兼容现有全部协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum Access {
    /// `dwDesiredAccess = 0`：只允许 `HidD_*` 控制传输。
    #[serde(rename = "zero")]
    Zero,
    /// `GENERIC_READ`。
    #[serde(rename = "read")]
    Read,
    /// `GENERIC_READ | GENERIC_WRITE`。
    #[serde(rename = "write")]
    #[default]
    Write,
}

/// 多步请求里的前置条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StepCondition {
    /// 到此步为止尚未读出有效电量（回退查询用）。
    #[serde(rename = "level_missing")]
    LevelMissing,
    /// 到此步为止已读出有效电量（后续电量收尾查询用）。
    #[serde(rename = "level_known")]
    LevelKnown,
}

/// 多步请求里的一步。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub action: StepAction,
    /// 该步要写的字节；读步骤为空。
    pub payload: Vec<u8>,
    /// 写完（或读完）后等待的毫秒数。
    pub wait_ms: u32,
    /// 该步应答必须匹配的字节（offset, value）；全匹配才算成功。
    pub expect: Vec<(u8, u8)>,
    /// 读步骤的应答长度；写步骤忽略。
    pub in_len: Option<u16>,
    /// 可选步骤：失败/无匹配不中止整个序列。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// 条件执行：按此前读结果决定是否执行本步。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<StepCondition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StepAction {
    #[serde(rename = "write")]
    Write,
    #[serde(rename = "read")]
    Read,
    /// 写 feature 报告（`HidD_SetFeature`）。
    #[serde(rename = "set_feature")]
    SetFeature,
    /// 读 feature 报告（`HidD_GetFeature`）。
    #[serde(rename = "get_feature")]
    GetFeature,
}

/// 动态偏移锚点：先在回包里找 `pattern`，再按相对偏移取字节。
///
/// 用于 TLV（雷神 `0x0225`）、分片重组后的帧（达摩鲨 `54 E3`）、
/// 以及「找 0x83 标记再取其后两字节」这类 0x83 通用帧。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Anchor {
    /// 要在回包里定位的字节序列；取第一次出现的位置。
    pub pattern: Vec<u8>,
    /// 相对锚点起点的偏移。
    pub offset: u8,
}

/// `request.access`；缺失 = 读写（兼容现有全部协议）。
fn parse_access(raw: Option<&Value>) -> Result<Access, String> {
    let Some(value) = raw.filter(|value| truthy(value)) else {
        return Ok(Access::default());
    };
    match as_text(value).trim().to_ascii_lowercase().as_str() {
        "zero" => Ok(Access::Zero),
        "read" => Ok(Access::Read),
        "write" => Ok(Access::Write),
        other => Err(format!(
            "request.access 只能是 zero / read / write，收到 {other}"
        )),
    }
}

/// `level.anchor` / `charging.anchor`；缺失 = 用静态 `offset`。
fn parse_anchor(raw: Option<&Value>, field: &str) -> Result<Option<Anchor>, String> {
    let Some(value) = raw.filter(|value| value.is_object()) else {
        return Ok(None);
    };
    let pattern = match sub(Some(value), "pattern") {
        Some(bytes) => hex_bytes(Some(bytes))
            .map_err(|error| format!("{field}.pattern 必须是十六进制字节串：{error}"))?,
        None => return Err(format!("{field}.pattern 缺失")),
    };
    if pattern.is_empty() {
        return Err(format!("{field}.pattern 不能为空"));
    }
    let offset = int_of(sub(Some(value), "offset"), Some(0))
        .filter(|n| (0..=255).contains(n))
        .ok_or_else(|| format!("{field}.offset 必须在 0..255"))?;
    Ok(Some(Anchor {
        pattern,
        offset: offset as u8,
    }))
}

/// `response.any_markers`：一组 `(offset, value)`，组内 AND、组间 OR。
fn parse_any_markers(raw: Option<&Value>) -> Result<Vec<Vec<(u8, u8)>>, String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut groups = Vec::with_capacity(items.len());
    for group in items {
        let Some(pairs) = group.as_array() else {
            return Err("response.any_markers 的每一组必须是数组".to_string());
        };
        let mut parsed = Vec::with_capacity(pairs.len());
        for pair in pairs {
            let Some(pair) = pair.as_array().filter(|pair| pair.len() == 2) else {
                return Err("response.any_markers 的每一项必须是 [offset, value]".to_string());
            };
            let offset = as_int(&pair[0])
                .filter(|n| (0..=255).contains(n))
                .ok_or_else(|| "response.any_markers 的 offset 必须在 0..255".to_string())?;
            let value = as_int(&pair[1])
                .filter(|n| (0..=255).contains(n))
                .ok_or_else(|| "response.any_markers 的 value 必须在 0..255".to_string())?;
            parsed.push((offset as u8, value as u8));
        }
        if parsed.is_empty() {
            return Err("response.any_markers 不能有空组".to_string());
        }
        groups.push(parsed);
    }
    Ok(groups)
}

/// `request.steps`；缺失 = 单帧 `payload`。
fn parse_steps(raw: Option<&Value>) -> Result<Option<Vec<Step>>, String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Ok(None);
    };
    if items.is_empty() {
        return Err("request.steps 不能是空数组".to_string());
    }
    let mut steps = Vec::with_capacity(items.len());
    for item in items {
        let Some(item) = item.as_object() else {
            return Err("request.steps 的每一项必须是对象".to_string());
        };
        let action = match item.get("action").map(as_text) {
            Some(text) => match text.trim().to_ascii_lowercase().as_str() {
                "write" => StepAction::Write,
                "read" => StepAction::Read,
                "set_feature" => StepAction::SetFeature,
                "get_feature" => StepAction::GetFeature,
                other => {
                    return Err(format!(
                        "request.steps[].action 只能是 write / read / set_feature / get_feature，收到 {other}"
                    ));
                }
            },
            None => return Err("request.steps[].action 缺失".to_string()),
        };
        // 读步骤没有要写的字节，payload_hex 写成空串是合法写法。
        let payload = match item.get("payload_hex") {
            Some(Value::String(text)) if text.trim().is_empty() => Vec::new(),
            Some(bytes) => hex_bytes(Some(bytes))
                .map_err(|error| format!("request.steps[].payload_hex：{error}"))?,
            None => Vec::new(),
        };
        let wait_ms = int_of(item.get("wait_ms"), Some(0))
            .filter(|n| (0..=60_000).contains(n))
            .ok_or_else(|| "request.steps[].wait_ms 必须在 0..60000".to_string())?
            as u32;
        let in_len = match item.get("in_len") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                as_int(value)
                    .filter(|n| (1..=1024).contains(n))
                    .ok_or_else(|| "request.steps[].in_len 必须在 1..1024".to_string())?
                    as u16,
            ),
        };
        let expect = match item.get("expect").and_then(Value::as_array) {
            None => Vec::new(),
            Some(pairs) => {
                let mut parsed = Vec::with_capacity(pairs.len());
                for pair in pairs {
                    let Some(pair) = pair.as_array().filter(|pair| pair.len() == 2) else {
                        return Err(
                            "request.steps[].expect 的每一项必须是 [offset, value]".to_string()
                        );
                    };
                    let offset = as_int(&pair[0])
                        .filter(|n| (0..=255).contains(n))
                        .ok_or_else(|| {
                            "request.steps[].expect 的 offset 必须在 0..255".to_string()
                        })?;
                    let value = as_int(&pair[1])
                        .filter(|n| (0..=255).contains(n))
                        .ok_or_else(|| {
                            "request.steps[].expect 的 value 必须在 0..255".to_string()
                        })?;
                    parsed.push((offset as u8, value as u8));
                }
                parsed
            }
        };
        let optional = item.get("optional").map(truthy).unwrap_or(false);
        let when = match item.get("when") {
            None | Some(Value::Null) => None,
            Some(value) => match as_text(value).trim().to_ascii_lowercase().as_str() {
                "level_missing" => Some(StepCondition::LevelMissing),
                "level_known" => Some(StepCondition::LevelKnown),
                other => {
                    return Err(format!(
                        "request.steps[].when 只能是 level_missing / level_known，收到 {other}"
                    ));
                }
            },
        };
        steps.push(Step {
            action,
            payload,
            wait_ms,
            expect,
            in_len,
            optional,
            when,
        });
    }
    Ok(Some(steps))
}

/// `sampling.min_interval_s`；缺失 = 不限制。
fn parse_min_interval(raw: Option<&Value>) -> Result<Option<u64>, String> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(value) => as_int(value)
            .filter(|n| (0..=86_400).contains(n))
            .map(|n| Some(n as u64))
            .ok_or_else(|| "sampling.min_interval_s 必须在 0..86400".to_string()),
    }
}

/// `response.level.frame` / `response.charging.frame`；缺失 = 用最后一个读应答。
fn parse_frame_index(raw: Option<&Value>, field: &str) -> Result<Option<u8>, String> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(value) => as_int(value)
            .filter(|n| (0..=15).contains(n))
            .map(|n| Some(n as u8))
            .ok_or_else(|| format!("{field} 必须在 0..15")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
// 变体名对应 profile JSON 里固定的 transport 取值，改名会破坏外置协议；
// 三个变体都以 Read 结尾是协议本身的名字，不是命名事故。
#[allow(clippy::enum_variant_names)]
pub enum Transport {
    #[serde(rename = "write_read")]
    WriteRead,
    #[serde(rename = "feature_read")]
    FeatureRead,
    /// SetFeature（写查询帧）→ 短暂等待 → GetFeature（读应答）。
    /// 凌豹 M5PRO / EWEADN S9 Pro 这类「feature 问答」设备用。
    #[serde(rename = "feature_write_read")]
    FeatureWriteRead,
    /// 只监听 Input Report，从不写；`passive` 参数控制缓存与首帧等待。
    #[serde(rename = "passive")]
    Passive,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Response {
    /// All byte markers must match; absent for legacy profiles.
    pub markers: Vec<(u8, u8)>,
    pub exact_length: Option<usize>,
    pub min_length: usize,
    /// 回包整包变换（在长度/markers/status 之前）。
    pub transform: ByteTransform,
    /// 回包校验和；不配置则不做校验。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<ChecksumSpec>,
    /// 「或」型帧白名单：任一组命中即接受。
    ///
    /// 现有 `markers` 是 AND 语义（全部必须匹配），表达不了「report 1 或 report 4」
    /// （八位堂 Pro 3）和「型号 ID 属于这组」（飞智）这类白名单。
    pub any_markers: Vec<Vec<(u8, u8)>>,
    pub status: StatusRule,
    pub level: LevelRule,
    pub charging: ChargingRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusRule {
    pub offset: Option<u8>,
    pub ok_values: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LevelFallback {
    pub offset: u8,
    pub frame: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LevelRule {
    pub offset: u8,
    pub encoding: LevelEncoding,
    pub min: i32,
    pub max: i32,
    pub scale: f64,
    pub add: f64,
    /// 可选位掩码（如 `0x7F`）：取值先与掩码按位与再进 min/max——
    /// DARKRIM/VGN kc2 等把充电位与百分比挤在同一字节。
    pub mask: Option<u8>,
    /// 可选动态锚点：给了就按「先找 pattern、再取相对偏移」定位，忽略 `offset`。
    pub anchor: Option<Anchor>,
    /// 多步协议里该值取自第几个读应答（0 起）；缺失 = 最后一个读应答。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<u8>,
    /// 备用电量字段：主 frame 解析失败时改从该 frame/offset 读取电量。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<LevelFallback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LevelEncoding {
    #[serde(rename = "u8")]
    U8,
    #[serde(rename = "u16le")]
    U16Le,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChargingRule {
    pub offset: Option<u8>,
    pub nonzero: bool,
    pub when_charging: Option<i32>,
    /// 多值充电状态（如 Rapoo VT 的 byte7=2/3 都算充电）；非空时优先于 `when_charging`。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub when_charging_any: Vec<i32>,
    /// 可选位掩码（如 `0x80`）：字节先按位与再判 nonzero/when_charging。
    pub mask: Option<u8>,
    /// 可选动态锚点：给了就按「先找 pattern、再取相对偏移」定位，忽略 `offset`。
    pub anchor: Option<Anchor>,
    /// 多步协议里该值取自第几个读应答（0 起）；缺失 = 最后一个读应答。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum WriteMode {
    #[serde(rename = "write_file")]
    #[default]
    WriteFile,
    /// `HidD_SetOutputReport`，用于必须走控制输出的设备（如 ROG PELTA）。
    #[serde(rename = "set_output_report")]
    SetOutputReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum ByteTransform {
    #[serde(rename = "none")]
    #[default]
    None,
    /// 整包按位取反（MCHOSE A7 等）。
    #[serde(rename = "invert")]
    Invert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ChecksumAlgo {
    #[serde(rename = "sum8")]
    Sum8,
    #[serde(rename = "xor8")]
    Xor8,
    #[serde(rename = "crc16_ccitt_false")]
    Crc16CcittFalse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum ChecksumEndian {
    #[serde(rename = "little")]
    #[default]
    Little,
    #[serde(rename = "big")]
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub enum ChecksumOut {
    #[serde(rename = "raw")]
    #[default]
    Raw,
    /// 取反：8 位 ^0xFF，16 位 ^0xFFFF。
    #[serde(rename = "not")]
    Not,
    /// `base - raw`（按位宽 wrapping）。
    #[serde(rename = "base_minus")]
    BaseMinus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecksumSpec {
    pub algo: ChecksumAlgo,
    /// 计算范围 `[start, end)`，按含 report ID 的缓冲计。
    pub start: u16,
    pub end: u16,
    /// 校验值写入/读取的起始偏移。
    pub target: u16,
    pub endian: ChecksumEndian,
    pub out: ChecksumOut,
    /// `out = base_minus` 时的基数。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<u16>,
    /// 计算前先把 target 字节清零。
    pub zero_target: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PassiveRule {
    /// 最后一次有效帧超过该秒数视为休眠；0 = 永不过期。
    pub stale_after_s: f64,
    /// 首帧最多等待的毫秒数。
    pub initial_wait_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sampling {
    pub attempts: u8,
    pub stable_count: u8,
    pub request_timeout_ms: u64,
    pub total_timeout_s: f64,
    pub pick: Pick,
    /// 该协议两次查询之间的最小间隔（秒）；`None` = 不限制。
    ///
    /// 每次查询都会把设备从休眠里叫醒，个别协议对频率有硬约束——
    /// 雷蛇 BlackShark V3 要求至少 5 分钟查一次，否则影响设备续航。
    pub min_interval_s: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Pick {
    #[serde(rename = "mode_nonzero")]
    ModeNonzero,
    #[serde(rename = "last")]
    Last,
    #[serde(rename = "median")]
    Median,
}

/// 单个坏文件的错误（`file` + `error` 两个字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileError {
    pub file: String,
    pub error: String,
}

impl ProfileError {
    pub fn new(file: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            error: error.into(),
        }
    }
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.file, self.error)
    }
}

// ---------- 解析工具（_int / _hex_bytes / _offset / _check） ----------

/// Python 的真值判断（`x or default` 用）。
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `str(x)`：字符串原样，其余按 Python 的文本形式（数组/对象退化为 JSON 文本）。
fn as_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

/// `str(obj.get(key) or "")`。
fn text_field(object: &Value, key: &str) -> String {
    match object.get(key) {
        Some(value) if truthy(value) => as_text(value),
        _ => String::new(),
    }
}

/// `obj.get(key)`（obj 非对象或缺失时为 None）。
fn sub<'a>(object: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    object.and_then(|value| value.get(key))
}

/// Python 的 `int(text, 0)`：支持 `0x` / `0o` / `0b` 前缀与数字间下划线。
fn parse_int_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|c| *c != '_').collect();
    let (negative, body) = match cleaned.as_bytes().first() {
        Some(b'-') => (true, &cleaned[1..]),
        Some(b'+') => (false, &cleaned[1..]),
        _ => (false, cleaned.as_str()),
    };
    let lowered = body.to_ascii_lowercase();
    let (digits, radix) = if let Some(rest) = lowered.strip_prefix("0x") {
        (rest, 16)
    } else if let Some(rest) = lowered.strip_prefix("0o") {
        (rest, 8)
    } else if let Some(rest) = lowered.strip_prefix("0b") {
        (rest, 2)
    } else {
        (lowered.as_str(), 10)
    };
    // 注：Python 的 base=0 会拒绝 "010"，这里按十进制接受（见文件末尾差异说明）。
    let magnitude = i64::from_str_radix(digits, radix).ok()?;
    Some(if negative { -magnitude } else { magnitude })
}

/// Python 的 `int(value)`（转换失败返回 None）。浮点向零截断，超大值饱和。
fn as_int(value: &Value) -> Option<i64> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).ok()
            } else {
                n.as_f64().map(|f| f as i64)
            }
        }
        Value::String(s) => parse_int_text(s),
        _ => None,
    }
}

/// Python 的 `_int(value, default)`：None / 转换失败都回落 default。
fn int_of(value: Option<&Value>, default: Option<i64>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => default,
        Some(value) => as_int(value).or(default),
    }
}

/// Python 的 `float(value)`。
fn as_float(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Python 的 `float(value or default)`：缺失/假值回落 default，解析失败报错。
fn float_or(value: Option<&Value>, default: f64, name: &str) -> Result<f64, String> {
    match value {
        None => Ok(default),
        Some(value) if !truthy(value) => Ok(default),
        Some(value) => as_float(value).ok_or_else(|| format!("{name} 不是数字")),
    }
}

/// 超出 i32 的值饱和（这里只能夹住）。
fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `'0x08 04' / '08,04' / '0804' → [0x08, 0x04]`；非法返回错误文本。
fn hex_bytes(value: Option<&Value>) -> Result<Vec<u8>, String> {
    let Some(Value::String(text)) = value else {
        return Err("payload_hex 必须是字符串".to_string());
    };
    let without_prefix = text.replace("0x", "").replace("0X", "");
    let cleaned: String = without_prefix
        .chars()
        .filter(|c| !(c.is_whitespace() || matches!(c, ',' | ';' | ':' | '_' | '-')))
        .collect();
    if cleaned.is_empty() {
        return Err("payload_hex 为空".to_string());
    }
    if !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("payload_hex 含非十六进制字符".to_string());
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("payload_hex 长度必须是偶数".to_string());
    }
    let mut payload = Vec::with_capacity(cleaned.len() / 2);
    let mut digits = cleaned.chars();
    while let (Some(high), Some(low)) = (digits.next(), digits.next()) {
        let high = high
            .to_digit(16)
            .ok_or_else(|| "payload_hex 含非十六进制字符".to_string())?;
        let low = low
            .to_digit(16)
            .ok_or_else(|| "payload_hex 含非十六进制字符".to_string())?;
        payload.push(((high << 4) | low) as u8);
    }
    if !(1..=1024).contains(&payload.len()) {
        return Err("payload_hex 必须是 1..1024 字节".to_string());
    }
    Ok(payload)
}

/// Python 的 `_offset`：0..255，解析失败报「缺失」。
fn offset_of(value: Option<&Value>, name: &str, default: Option<i64>) -> Result<u8, String> {
    let number = int_of(value, default).ok_or_else(|| format!("{name} 缺失"))?;
    if !(0..=255).contains(&number) {
        return Err(format!("{name} 必须在 0..255"));
    }
    Ok(number as u8)
}

/// `[a-z0-9][a-z0-9_.-]{0,63}`（整串匹配，含 `\Z` 语义）。
fn valid_id(id: &str) -> bool {
    let count = id.chars().count();
    if count == 0 || count > 64 {
        return false;
    }
    let mut chars = id.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && chars
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
}

// ---------- 归一化 ----------

/// 把 JSON 归一化成读取端直接可用的结构（对应 `profiles.normalize`）。
fn parse_transform(raw: Option<&Value>, field: &str) -> Result<ByteTransform, String> {
    let text = match raw {
        None | Some(Value::Null) => "none".to_string(),
        Some(value) if truthy(value) => as_text(value),
        _ => return Err(format!("{field} 只能是 none / invert")),
    };
    match text.trim().to_lowercase().as_str() {
        "none" => Ok(ByteTransform::None),
        "invert" => Ok(ByteTransform::Invert),
        _ => Err(format!("{field} 只能是 none / invert")),
    }
}

fn checksum_spec(raw: Option<&Value>, field: &str) -> Result<Option<ChecksumSpec>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(format!("{field} 必须是对象"));
    }

    let algo_text = match value.get("algo") {
        Some(value) if truthy(value) => as_text(value),
        _ => "sum8".to_string(),
    };
    let algo = match algo_text.trim().to_lowercase().as_str() {
        "sum8" => ChecksumAlgo::Sum8,
        "xor8" => ChecksumAlgo::Xor8,
        "crc16_ccitt_false" => ChecksumAlgo::Crc16CcittFalse,
        _ => {
            return Err(format!(
                "{field}.algo 只能是 sum8 / xor8 / crc16_ccitt_false"
            ));
        }
    };
    let width = match algo {
        ChecksumAlgo::Crc16CcittFalse => 2,
        _ => 1,
    };

    let start = int_of(value.get("start"), Some(0)).unwrap_or(0);
    let end = int_of(value.get("end"), None).ok_or_else(|| format!("{field}.end 必填"))?;
    if !(0..=1024).contains(&start) || !(1..=1024).contains(&end) || start >= end {
        return Err(format!(
            "{field}.start/end 必须满足 0 <= start < end <= 1024"
        ));
    }
    let target = int_of(value.get("target"), None).ok_or_else(|| format!("{field}.target 必填"))?;
    if !(0..=1024).contains(&target) || target + width > 1024 {
        return Err(format!("{field}.target 越界"));
    }

    let endian_text = match value.get("endian") {
        Some(value) if truthy(value) => as_text(value),
        _ => "little".to_string(),
    };
    let endian = match endian_text.trim().to_lowercase().as_str() {
        "little" => ChecksumEndian::Little,
        "big" => ChecksumEndian::Big,
        _ => return Err(format!("{field}.endian 只能是 little / big")),
    };
    let out_text = match value.get("out") {
        Some(value) if truthy(value) => as_text(value),
        _ => "raw".to_string(),
    };
    let out = match out_text.trim().to_lowercase().as_str() {
        "raw" => ChecksumOut::Raw,
        "not" => ChecksumOut::Not,
        "base_minus" => ChecksumOut::BaseMinus,
        _ => return Err(format!("{field}.out 只能是 raw / not / base_minus")),
    };
    let base = match int_of(value.get("base"), None) {
        None => None,
        Some(n) if (0..=0xFFFF).contains(&n) => Some(n as u16),
        Some(_) => return Err(format!("{field}.base 必须在 0..0xFFFF")),
    };
    if out == ChecksumOut::BaseMinus && base.is_none() {
        return Err(format!("{field}.out=base_minus 时必须给 base"));
    }
    let zero_target = value.get("zero_target").map(truthy).unwrap_or(false);

    Ok(Some(ChecksumSpec {
        algo,
        start: start as u16,
        end: end as u16,
        target: target as u16,
        endian,
        out,
        base,
        zero_target,
    }))
}

pub fn normalize(raw: &Value, source: &str, fallback_id: &str) -> Result<Profile, String> {
    if !raw.is_object() {
        return Err("profile 顶层必须是对象".to_string());
    }

    let id_text = match raw.get("id") {
        Some(value) if truthy(value) => as_text(value),
        _ => fallback_id.to_string(),
    };
    let id = id_text.trim().to_lowercase();
    if !valid_id(&id) {
        return Err("id 非法（只允许小写字母/数字/._-，最长 64）".to_string());
    }

    let version = int_of(raw.get("schema_version"), Some(1)).unwrap_or(1);
    if version != i64::from(SCHEMA_VERSION) {
        return Err(format!(
            "不支持的 schema_version={version}（当前 {SCHEMA_VERSION}）"
        ));
    }

    let mut known_ids = Vec::new();
    if let Some(items) = raw.get("known_ids").and_then(Value::as_array) {
        for item in items {
            if !item.is_object() {
                continue;
            }
            let vid = text_field(item, "vid").trim().to_uppercase();
            if vid.is_empty() {
                continue;
            }
            known_ids.push(KnownId {
                vid,
                pid: text_field(item, "pid").trim().to_uppercase(),
                wired_pid: text_field(item, "wired_pid").trim().to_uppercase(),
            });
        }
    }

    let match_raw = raw.get("match").filter(|value| value.is_object());
    let usage_page = int_of(sub(match_raw, "usage_page"), Some(0xFF02)).unwrap_or(0xFF02);
    if !(0..=0xFFFF).contains(&usage_page) {
        return Err("match.usage_page 必须在 0..0xFFFF".to_string());
    }
    let usage = match sub(match_raw, "usage") {
        None | Some(Value::Null) => None,
        Some(value) => match as_int(value) {
            Some(n) if (0..=0xFFFF).contains(&n) => Some(n as u16),
            _ => return Err("match.usage 非法".to_string()),
        },
    };
    let require_pid_hit = sub(match_raw, "require_pid_hit")
        .map(truthy)
        .unwrap_or(false);
    let interface = match sub(match_raw, "interface") {
        None | Some(Value::Null) => None,
        Some(value) => match as_int(value) {
            Some(n) if (0..=255).contains(&n) => Some(n as u8),
            _ => return Err("match.interface 必须在 0..255".to_string()),
        },
    };
    let collection = match sub(match_raw, "collection") {
        None | Some(Value::Null) => None,
        Some(value) => match as_int(value) {
            Some(n) if (0..=255).contains(&n) => Some(n as u8),
            _ => return Err("match.collection 必须在 0..255".to_string()),
        },
    };
    let feature_len = match sub(match_raw, "feature_len") {
        None | Some(Value::Null) => None,
        Some(value) => match as_int(value) {
            Some(n) if (1..=1024).contains(&n) => Some(n as u16),
            _ => return Err("match.feature_len 必须在 1..1024".to_string()),
        },
    };
    let ignore_usage_page = sub(match_raw, "ignore_usage_page")
        .map(truthy)
        .unwrap_or(false);

    let request_raw = raw.get("request").filter(|value| value.is_object());
    let transport_text = match sub(request_raw, "transport") {
        Some(value) if truthy(value) => as_text(value),
        _ => "write_read".to_string(),
    };
    let transport = match transport_text.trim().to_lowercase().as_str() {
        "write_read" => Transport::WriteRead,
        "feature_read" => Transport::FeatureRead,
        "feature_write_read" => Transport::FeatureWriteRead,
        "passive" => Transport::Passive,
        _ => {
            return Err(
                "request.transport 只能是 write_read / feature_read / feature_write_read / passive"
                    .to_string(),
            );
        }
    };
    // feature_read / passive 完全不看 payload_hex（哪怕是非法写法）；
    // feature_write_read 的查询帧在 payload 里，必须解析。
    // 有 `steps` 时单帧 payload 不参与读取，不该强制要求它存在。
    let has_steps = sub(request_raw, "steps")
        .and_then(Value::as_array)
        .is_some_and(|steps| !steps.is_empty());
    let payload = if matches!(
        transport,
        Transport::WriteRead | Transport::FeatureWriteRead
    ) && !has_steps
    {
        hex_bytes(sub(request_raw, "payload_hex"))?
    } else {
        Vec::new()
    };

    let out_len = match int_of(sub(request_raw, "out_len"), None) {
        None => None,
        Some(n) if (1..=1024).contains(&n) => Some(n as u16),
        Some(_) => return Err("request.out_len 必须在 1..1024".to_string()),
    };
    let in_len = match int_of(sub(request_raw, "in_len"), None) {
        None => None,
        Some(n) if (1..=1024).contains(&n) => Some(n as u16),
        Some(_) => return Err("request.in_len 必须在 1..1024".to_string()),
    };
    let report_id = match int_of(sub(request_raw, "report_id"), None) {
        None => None,
        Some(n) if (0..=255).contains(&n) => Some(n as u8),
        Some(_) => return Err("request.report_id 必须在 0..255".to_string()),
    };
    let write_mode = match sub(request_raw, "write_mode")
        .filter(|value| truthy(value))
        .map(as_text)
        .unwrap_or_else(|| "write_file".to_string())
        .trim()
        .to_lowercase()
        .as_str()
    {
        "write_file" => WriteMode::WriteFile,
        "set_output_report" => WriteMode::SetOutputReport,
        _ => return Err("request.write_mode 只能是 write_file / set_output_report".to_string()),
    };
    if write_mode == WriteMode::SetOutputReport && transport != Transport::WriteRead {
        return Err("request.write_mode=set_output_report 只允许用于 write_read".to_string());
    }
    let request_transform = parse_transform(sub(request_raw, "transform"), "request.transform")?;
    let request_checksum = checksum_spec(sub(request_raw, "checksum"), "request.checksum")?;
    let steps = parse_steps(sub(request_raw, "steps"))?;

    let response_raw = raw.get("response").filter(|value| value.is_object());
    let min_length = int_of(sub(response_raw, "min_length"), Some(7)).unwrap_or(7);
    if !(1..=1024).contains(&min_length) {
        return Err("response.min_length 必须在 1..1024".to_string());
    }

    let exact_length = match int_of(sub(response_raw, "exact_length"), None) {
        None => None,
        Some(n) if (min_length..=1024).contains(&n) => Some(n as usize),
        Some(_) => return Err("response.exact_length 必须在 min_length..1024".to_string()),
    };
    let response_transform = parse_transform(sub(response_raw, "transform"), "response.transform")?;
    let response_checksum = checksum_spec(sub(response_raw, "checksum"), "response.checksum")?;
    let markers = match sub(response_raw, "markers") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                let pair = item
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| "response.markers 必须是 [offset, byte] 数组".to_string())?;
                let offset = offset_of(pair.first(), "response.markers.offset", None)?;
                let byte = as_int(&pair[1])
                    .filter(|n| (0..=255).contains(n))
                    .ok_or_else(|| "response.markers.byte 必须在 0..255".to_string())?;
                Ok((offset, byte as u8))
            })
            .collect::<Result<Vec<_>, String>>()?,
        Some(_) => return Err("response.markers 必须是数组".to_string()),
    };

    let status_raw = response_raw
        .and_then(|value| value.get("status"))
        .filter(|value| value.is_object());
    let status_offset = match sub(status_raw, "offset") {
        None | Some(Value::Null) => None,
        Some(value) => Some(offset_of(Some(value), "response.status.offset", None)?),
    };
    let ok_values = match sub(status_raw, "ok_values") {
        None => vec![0],
        Some(Value::Array(items)) if !items.is_empty() => items
            .iter()
            .map(|value| clamp_i32(as_int(value).unwrap_or(-9999)))
            .collect(),
        Some(_) => return Err("response.status.ok_values 必须是非空数组".to_string()),
    };

    let level_raw = response_raw
        .and_then(|value| value.get("level"))
        .filter(|value| value.is_object());
    let level_offset = offset_of(sub(level_raw, "offset"), "response.level.offset", Some(6))?;
    let encoding_text = match sub(level_raw, "encoding") {
        Some(value) if truthy(value) => as_text(value),
        _ => "u8".to_string(),
    };
    let encoding = match encoding_text.trim().to_lowercase().as_str() {
        "u8" => LevelEncoding::U8,
        "u16le" => LevelEncoding::U16Le,
        _ => return Err("response.level.encoding 只能是 u8 / u16le".to_string()),
    };
    let level_min = clamp_i32(int_of(sub(level_raw, "min"), Some(0)).unwrap_or(0));
    let level_max = clamp_i32(int_of(sub(level_raw, "max"), Some(100)).unwrap_or(100));
    if level_min > level_max {
        return Err("response.level.min 不能大于 max".to_string());
    }
    let scale = float_or(sub(level_raw, "scale"), 1.0, "response.level.scale")?;
    let add = float_or(sub(level_raw, "add"), 0.0, "response.level.add")?;
    let level_mask = int_of(sub(level_raw, "mask"), None).map(|value| value.clamp(0, 255) as u8);
    // `scale: 0` 已被 `or 1.0` 吞成 1.0；这条只在 `"scale": "0"` 这类字符串写法下触发。
    if scale == 0.0 {
        return Err("response.level.scale 不能为 0".to_string());
    }

    let charging_raw = response_raw
        .and_then(|value| value.get("charging"))
        .filter(|value| value.is_object());
    let charging_offset = match sub(charging_raw, "offset") {
        None | Some(Value::Null) => None,
        Some(value) => Some(offset_of(Some(value), "response.charging.offset", None)?),
    };
    let when_charging = int_of(sub(charging_raw, "when_charging"), None).map(clamp_i32);
    let when_charging_any = match sub(charging_raw, "when_charging_any") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|value| clamp_i32(as_int(value).unwrap_or(-9999)))
            .collect(),
        Some(_) => return Err("response.charging.when_charging_any 必须是数组".to_string()),
    };
    let charging_nonzero = sub(charging_raw, "nonzero").map(truthy).unwrap_or(true);
    let charging_mask =
        int_of(sub(charging_raw, "mask"), None).map(|value| value.clamp(0, 255) as u8);
    let level_frame = parse_frame_index(sub(level_raw, "frame"), "response.level.frame")?;
    let level_fallback = match sub(level_raw, "fallback") {
        None | Some(Value::Null) => None,
        Some(fallback_raw) => Some(LevelFallback {
            offset: offset_of(
                sub(Some(fallback_raw), "offset"),
                "response.level.fallback.offset",
                None,
            )?,
            frame: parse_frame_index(
                sub(Some(fallback_raw), "frame"),
                "response.level.fallback.frame",
            )?,
        }),
    };
    let charging_frame =
        parse_frame_index(sub(charging_raw, "frame"), "response.charging.frame")?;
    let fallback_frame = level_fallback.as_ref().and_then(|fallback| fallback.frame);
    if level_frame.is_some() || charging_frame.is_some() || fallback_frame.is_some() {
        let reads = steps
            .as_ref()
            .map(|steps| {
                steps
                    .iter()
                    .filter(|step| matches!(step.action, StepAction::Read | StepAction::GetFeature))
                    .count()
            })
            .unwrap_or(0);
        for (field, frame) in [
            ("response.level.frame", level_frame),
            ("response.level.fallback.frame", fallback_frame),
            ("response.charging.frame", charging_frame),
        ] {
            if let Some(index) = frame {
                if reads == 0 {
                    return Err(format!("{field} 需要 request.steps 且至少一个读步骤"));
                }
                if usize::from(index) >= reads {
                    return Err(format!("{field}={index} 超出读步骤数 {reads}"));
                }
            }
        }
    }

    let sampling_raw = raw.get("sampling").filter(|value| value.is_object());
    let attempts = int_of(sub(sampling_raw, "attempts"), Some(3)).unwrap_or(3);
    if !(1..=8).contains(&attempts) {
        return Err("sampling.attempts 必须在 1..8".to_string());
    }
    let stable_count = int_of(sub(sampling_raw, "stable_count"), Some(2)).unwrap_or(2);
    if !(1..=attempts).contains(&stable_count) {
        return Err("sampling.stable_count 必须在 1..attempts".to_string());
    }
    let request_timeout_ms =
        int_of(sub(sampling_raw, "request_timeout_ms"), Some(1200)).unwrap_or(1200);
    if !(100..=10_000).contains(&request_timeout_ms) {
        return Err("sampling.request_timeout_ms 必须在 100..10000".to_string());
    }
    let total_timeout_s = float_or(
        sub(sampling_raw, "total_timeout_s"),
        4.5,
        "sampling.total_timeout_s",
    )?;
    if !(1.0..=30.0).contains(&total_timeout_s) {
        return Err("sampling.total_timeout_s 必须在 1..30".to_string());
    }
    let pick_text = match sub(sampling_raw, "pick") {
        Some(value) if truthy(value) => as_text(value),
        _ => "mode_nonzero".to_string(),
    };
    let pick = match pick_text.trim().to_lowercase().as_str() {
        "mode_nonzero" => Pick::ModeNonzero,
        "last" => Pick::Last,
        "median" => Pick::Median,
        _ => return Err("sampling.pick 只能是 mode_nonzero / last / median".to_string()),
    };

    let passive = if transport == Transport::Passive {
        let passive_raw = raw.get("passive").filter(|value| value.is_object());
        let stale_after_s = float_or(
            sub(passive_raw, "stale_after_s"),
            15.0,
            "passive.stale_after_s",
        )?;
        if !(0.0..=86_400.0).contains(&stale_after_s) {
            return Err("passive.stale_after_s 必须在 0..86400".to_string());
        }
        let initial_wait_ms =
            int_of(sub(passive_raw, "initial_wait_ms"), Some(2500)).unwrap_or(2500);
        if !(0..=10_000).contains(&initial_wait_ms) {
            return Err("passive.initial_wait_ms 必须在 0..10000".to_string());
        }
        if markers.is_empty() && status_offset.is_none() {
            return Err("passive profile 必须至少有一条 markers 或 status.offset".to_string());
        }
        Some(PassiveRule {
            stale_after_s,
            initial_wait_ms: initial_wait_ms as u64,
        })
    } else {
        None
    };

    let label = {
        let text = text_field(raw, "label");
        if text.is_empty() { id.clone() } else { text }
    };
    let vendor = {
        let text = text_field(raw, "vendor");
        if text.is_empty() {
            "其他".to_string()
        } else {
            text
        }
    };
    let keywords = match raw.get("keywords") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        Some(value) if truthy(value) => as_text(value),
        _ => String::new(),
    };
    let model_code = match raw.get("model_code") {
        None | Some(Value::Null) => None,
        Some(value) => match as_int(value) {
            Some(n) if (0..=0xFFFF).contains(&n) => Some(n as u16),
            _ => return Err("model_code 必须在 0..0xFFFF".to_string()),
        },
    };

    Ok(Profile {
        id,
        label,
        vendor,
        keywords,
        model_code,
        schema_version: SCHEMA_VERSION,
        source: source.to_string(),
        enabled: raw.get("enabled").map(truthy).unwrap_or(true),
        notes: text_field(raw, "notes"),
        known_ids,
        passive,
        match_rule: MatchRule {
            usage_page: usage_page as u16,
            usage,
            interface,
            collection,
            feature_len,
            ignore_usage_page,
            require_pid_hit,
        },
        request: Request {
            transport,
            payload,
            out_len,
            in_len,
            report_id,
            read_matching: sub(request_raw, "read_matching")
                .map(truthy)
                .unwrap_or(false),
            write_mode,
            transform: request_transform,
            checksum: request_checksum,
            access: parse_access(sub(request_raw, "access"))?,
            steps,
        },
        response: Response {
            markers,
            any_markers: parse_any_markers(sub(response_raw, "any_markers"))?,
            exact_length,
            min_length: min_length as usize,
            transform: response_transform,
            checksum: response_checksum,
            status: StatusRule {
                offset: status_offset,
                ok_values,
            },
            level: LevelRule {
                offset: level_offset,
                encoding,
                min: level_min,
                max: level_max,
                scale,
                add,
                mask: level_mask,
                anchor: parse_anchor(sub(level_raw, "anchor"), "response.level.anchor")?,
                frame: level_frame,
                fallback: level_fallback,
            },
            charging: ChargingRule {
                offset: charging_offset,
                nonzero: charging_nonzero,
                when_charging,
                when_charging_any,
                mask: charging_mask,
                anchor: parse_anchor(sub(charging_raw, "anchor"), "response.charging.anchor")?,
                frame: charging_frame,
            },
        },
        sampling: Sampling {
            attempts: attempts as u8,
            stable_count: stable_count as u8,
            request_timeout_ms: request_timeout_ms as u64,
            total_timeout_s,
            pick,
            min_interval_s: parse_min_interval(sub(sampling_raw, "min_interval_s"))?,
        },
    })
}

// ---------- 加载 ----------

/// 只缓存不可变的内置基表及归一化错误；外置覆盖总在独立克隆上进行。
fn builtin_profiles() -> &'static (HashMap<String, Profile>, Vec<ProfileError>) {
    static BUILTINS: OnceLock<(HashMap<String, Profile>, Vec<ProfileError>)> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        let mut table = HashMap::new();
        let mut errors = Vec::new();
        for text in [
            BUILTIN_JSON,
            COMMUNITY_JSON,
            COMMUNITY2_JSON,
            COMMUNITY3_JSON,
            COMMUNITY4_JSON,
            COMMUNITY5_JSON,
            COMMUNITY6_JSON,
            COMMUNITY7_JSON,
            COMMUNITY8_JSON,
            COMMUNITY9_JSON,
            COMMUNITY10_JSON,
            COMMUNITY11_JSON,
            COMMUNITY12_JSON,
            COMMUNITY13_JSON,
            COMMUNITY14_JSON,
            COMMUNITY15_JSON,
        ] {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) {
                for (id, raw) in map {
                    match normalize(&raw, "builtin", &id) {
                        Ok(profile) => {
                            table.insert(profile.id.clone(), profile);
                        }
                        Err(error) => {
                            errors.push(ProfileError::new(format!("builtin:{id}"), error))
                        }
                    }
                }
            }
        }
        (table, errors)
    })
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// 目录下的 `*.json`（Windows 文件名大小写不敏感，与 Python `glob` 一致）。
fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect()
}

fn read_profile(path: &Path, source: &str) -> Result<(Profile, Value), String> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let raw: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let profile = normalize(&raw, source, &file_stem(path))?;
    Ok((profile, raw))
}

/// 加载协议表：内置 → `dirs` 反转（父目录先、本级后覆盖）。
///
/// 返回 `(id -> profile, 错误列表)`。调用方想要 `profile-errors.log` 时，
/// 自己把错误列表交给 [`log_errors`]（在 `load` 里直接写日志，这里拆开，
/// 因为路径由调用方决定）。
///
/// 外置目录的文件列表与 mtime/长度作为缓存键：文件不变时复用解析结果，
/// 外置 JSON 一旦修改或增删，键变化后会重新解析，保持实时生效。
pub fn load(dirs: &[PathBuf]) -> (HashMap<String, Profile>, Vec<ProfileError>) {
    use std::time::UNIX_EPOCH;

    #[derive(Clone, PartialEq, Eq, Hash)]
    struct FileKey {
        path: PathBuf,
        len: u64,
        modified: Option<u128>,
    }

    #[derive(Clone, PartialEq, Eq, Hash)]
    struct CacheKey {
        dirs: Vec<PathBuf>,
        files: Vec<FileKey>,
    }

    static CACHE: OnceLock<Mutex<HashMap<CacheKey, (HashMap<String, Profile>, Vec<ProfileError>)>>> =
        OnceLock::new();

    let mut files = Vec::new();
    for dir in dirs.iter().rev() {
        let mut list = json_files(dir);
        list.sort();
        for path in list {
            let meta = std::fs::metadata(&path).ok();
            let len = meta.as_ref().map_or(0, |meta| meta.len());
            let modified = meta
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|elapsed| elapsed.as_nanos());
            files.push(FileKey {
                path,
                len,
                modified,
            });
        }
    }
    let key = CacheKey {
        dirs: dirs.to_vec(),
        files,
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }

    let (mut table, mut errors) = builtin_profiles().clone();

    for dir in dirs.iter().rev() {
        let mut files = json_files(dir);
        files.sort();
        for path in files {
            let source = path.to_string_lossy().to_string();
            match read_profile(&path, &source) {
                Ok((mut profile, raw)) => {
                    if profile.enabled {
                        // 同 id 整体覆盖内置/前一个文件，协议字段不做合并；
                        // 但 vendor/keywords 是纯展示字段，外置 JSON 没写时
                        // 沿用被覆盖条目，免得条目掉回「其他」组、搜索失联。
                        if let Some(old) = table.get(&profile.id) {
                            if raw.get("vendor").is_none() {
                                profile.vendor = old.vendor.clone();
                            }
                            if raw.get("keywords").is_none() {
                                profile.keywords = old.keywords.clone();
                            }
                        }
                        table.insert(profile.id.clone(), profile);
                    } else {
                        // `enabled: false` 连内置一起移除。
                        table.remove(&profile.id);
                    }
                }
                Err(error) => errors.push(ProfileError::new(source, error)),
            }
        }
    }

    for error in &errors {
        eprintln!("[profile] 跳过 {}: {}", error.file, error.error);
    }
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 {
            guard.clear();
        }
        guard.insert(key, (table.clone(), errors.clone()));
    }
    (table, errors)
}

// ---------- 选协议 ----------

/// 同 VID/PID 精确命中的所有 profile（不含只写 VID 的通配条目），按 id 字典序。
///
/// 多个品牌共用一颗公版接收器时（如 `3554:FA09`），调用方可再按会话 ACK
/// 型号码从这批候选里选真正归属的协议。
pub fn exact_matches<'a>(
    vid: &str,
    pid: &str,
    wired_pid: &str,
    table: &'a HashMap<String, Profile>,
) -> Vec<&'a Profile> {
    let vid = vid.trim().to_uppercase();
    if vid.is_empty() {
        return Vec::new();
    }
    let pids = super::candidate_pids(pid, wired_pid);
    if pids.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<&Profile> = table
        .values()
        .filter(|profile| {
            profile.known_ids.iter().any(|known| {
                known.vid == vid
                    && ((!known.pid.is_empty() && pids.contains(&known.pid))
                        || (!known.wired_pid.is_empty() && pids.contains(&known.wired_pid)))
            })
        })
        .collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// 按 vid/pid/wired_pid 反查 profile（`known_ids` 匹配，不看 `match`）。
///
/// 取第一个命中；`HashMap` 无序，这里按 id 字典序取最小者，
/// 保证结果确定（多个 profile 同时命中时取字典序最小者）。
pub fn for_ids<'a>(
    vid: &str,
    pid: &str,
    wired_pid: &str,
    table: &'a HashMap<String, Profile>,
) -> Option<&'a Profile> {
    let vid = vid.trim().to_uppercase();
    if vid.is_empty() {
        return None;
    }
    let pids = super::candidate_pids(pid, wired_pid);
    // 精确 PID 命中优先于 vid 通配：0B05/36F9 全系通配条目不能抢走
    // Omni、PELTA、X7 等带明确 PID 的协议（同表字典序裁决时会踩到）。
    let exact = exact_matches(&vid, pid, wired_pid, table);
    if let Some(profile) = exact.first() {
        return Some(profile);
    }
    table
        .iter()
        .filter(|(_, profile)| {
            profile.known_ids.iter().any(|known| {
                known.vid == vid
                    && (pids.is_empty()
                        || known.pid.is_empty()
                        || pids.contains(&known.pid)
                        || (!known.wired_pid.is_empty() && pids.contains(&known.wired_pid)))
            })
        })
        .min_by(|a, b| a.0.cmp(b.0))
        .map(|(_, profile)| profile)
}

/// 两条协议在匹配与读写规则上是否等价（忽略 id、名称、说明等展示字段）。
///
/// 共用 VID:PID 的候选型号如果都落到等价协议上，选哪个都不会读错。
#[must_use]
pub fn same_wire_protocol(a: &Profile, b: &Profile) -> bool {
    a.match_rule == b.match_rule
        && a.request == b.request
        && a.response == b.response
        && a.passive == b.passive
        && a.sampling.min_interval_s == b.sampling.min_interval_s
}

/// 解析顺序：显式 `dev.profile` → 显式 `dev.model` 的默认协议 → `known_ids` 推断 →
/// `key == "mouse"` 默认 profile。
///
/// 显式 profile 不存在时返回 `None`（调用方按 error 处理，不静默回退）。
pub fn for_device<'a>(
    dev: &DeviceSpec,
    table: &'a HashMap<String, Profile>,
) -> Option<&'a Profile> {
    let explicit = dev.profile.trim().to_lowercase();
    if !explicit.is_empty() {
        return table.get(&explicit);
    }
    if let Some(profile) = crate::battery::models::profile_for_model(
        &dev.model,
        &dev.vid,
        &dev.pid,
        &dev.wired_pid,
    ) && let Some(found) = table.get(profile)
    {
        return Some(found);
    }
    if let Some(profile) = for_ids(&dev.vid, &dev.pid, &dev.wired_pid, table) {
        return Some(profile);
    }
    if dev.key == "mouse" {
        return table.get(DEFAULT_PROFILE);
    }
    None
}

// ---------- 错误日志 ----------

/// 追加错误到 `dir/profile-errors.log`，只保留最后 200 行；任何失败都静默。
pub fn log_errors(dir: &Path, errors: &[ProfileError]) {
    if errors.is_empty() {
        return;
    }
    let _ = write_errors(dir, errors);
}

fn write_errors(dir: &Path, errors: &[ProfileError]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("profile-errors.log");
    // 读不到/非法 UTF-8 都当作空历史（退化为丢弃旧行）。
    let existing = std::fs::read(&path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    if lines.len() > 160 {
        lines.drain(..lines.len() - 160);
    }
    let stamp = timestamp();
    for error in errors {
        lines.push(format!("[{stamp}] {}: {}", error.file, error.error));
    }
    if lines.len() > 200 {
        lines.drain(..lines.len() - 200);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text)
}

/// `[YYYY-MM-DD HH:MM:SS]`（本地时间）。
fn timestamp() -> String {
    let (year, month, day, hour, minute, second) = local_parts();
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Windows 本地时间。`GetLocalTime` 属于 `Win32_System_SystemInformation`，
/// 当前 Cargo.toml 没开这个 feature（也不允许改），所以这里直接声明。
#[cfg(windows)]
fn local_parts() -> (i32, u32, u32, u32, u32, u32) {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        _day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        _milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
    }

    let mut st = SystemTime {
        year: 0,
        month: 0,
        _day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        _milliseconds: 0,
    };
    // SAFETY: 指针指向本函数栈上的 SYSTEMTIME（8 × u16，与 Win32 布局一致），
    // GetLocalTime 只写这 16 字节，不会越界。
    unsafe { GetLocalTime(&mut st) };
    (
        i32::from(st.year),
        u32::from(st.month),
        u32::from(st.day),
        u32::from(st.hour),
        u32::from(st.minute),
        u32::from(st.second),
    )
}

/// 非 Windows 目标没有 `GetLocalTime`，退化为 UTC（本项目只在 Windows 运行）。
#[cfg(not(windows))]
fn local_parts() -> (i32, u32, u32, u32, u32, u32) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year as i32,
        month as u32,
        day as u32,
        (rest / 3600) as u32,
        (rest % 3600 / 60) as u32,
        (rest % 60) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expansion_ids_resolve_to_their_intended_protocols() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, wired_pid, profile) in [
            ("373B", "104D", "", "compx-ff02-17b"),
            ("373B", "104D", "103F", "compx-ff02-17b"),
            ("3554", "FB3D", "", "vgn-f2-compx"),
            ("3554", "F5F7", "F5F6", "scyrox-8k"),
            ("3554", "F508", "", "pulsar-x2"),
            ("3710", "3414", "", "pulsar-x2"),
            ("33E4", "3854", "", "g-wolves-new"),
            ("3554", "F5D5", "", "aula-f108"),
            ("0B05", "1A66", "", "asus-rog-mouse"),
            ("0B05", "1A68", "", "asus-rog-mouse"),
            ("054C", "0FA8", "", "sony-inzone-h9-ii"),
            ("3837", "3033", "", "mchose-glw-keyboard"),
            ("3837", "1015", "", "mchose-qhw-0900-keyboard"),
            ("3837", "201B", "", "mchose-kb"),
        ] {
            assert_eq!(
                for_ids(vid, pid, wired_pid, &table).map(|profile| profile.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn for_device_prefers_explicit_model_profile_when_ids_are_shared() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let spec = |model: &str| DeviceSpec {
            vid: "320F".to_string(),
            pid: "5088".to_string(),
            model: model.to_string(),
            ..DeviceSpec::default()
        };
        assert_eq!(
            for_device(&spec("rainy75-keyboard"), &table).map(|p| p.id.as_str()),
            Some("rainy75-keyboard")
        );
        assert_eq!(
            for_device(&spec("wob-wave75"), &table).map(|p| p.id.as_str()),
            Some("rainy75-keyboard")
        );
        assert_eq!(
            for_device(&spec("vgn-v98-pro"), &table).map(|p| p.id.as_str()),
            Some("vgn-v98-kb")
        );
        assert_eq!(
            for_device(&spec("atk-v75x"), &table).map(|p| p.id.as_str()),
            Some("atk-v75x")
        );
        assert_eq!(
            for_device(&spec(""), &table).map(|p| p.id.as_str()),
            Some("atk-v75x")
        );
    }

    #[test]
    fn for_device_ignores_model_that_does_not_cover_current_pid() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let spec = |model: &str| DeviceSpec {
            vid: "373B".to_string(),
            pid: "11D9".to_string(),
            model: model.to_string(),
            ..DeviceSpec::default()
        };
        // 旧配置残留的 10D8 型号不能把 11D9 的 CompX 协议抢成 Holtek FF10。
        assert_eq!(
            for_device(&spec("atk-x1-holtek"), &table).map(|p| p.id.as_str()),
            Some("atk-f1-family")
        );
        assert_eq!(
            for_device(&spec("atk-f1-pro-max"), &table).map(|p| p.id.as_str()),
            Some("atk-f1-family")
        );
        assert_eq!(
            for_device(&spec(""), &table).map(|p| p.id.as_str()),
            Some("atk-f1-family")
        );
    }

    #[test]
    fn mchose_glw_keyboard_uses_3033_func_config_not_qhw() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-glw-keyboard"];
        assert_eq!(profile.match_rule.usage_page, 0x0001);
        assert_eq!(profile.match_rule.usage, Some(0x0000));
        assert!(!profile.match_rule.ignore_usage_page);
        assert_eq!(
            profile.request.payload,
            vec![0x00, 0x55, 0x05, 0x00, 0x38, 0x38, 0x00, 0x00, 0x00]
        );
        assert_eq!(profile.request.out_len, Some(65));
        assert_eq!(profile.request.in_len, Some(65));
        assert!(profile.request.steps.is_none());
        assert_eq!(profile.response.exact_length, Some(65));
        let checksum = profile
            .response
            .checksum
            .as_ref()
            .expect("GLW 回包 sum8 校验");
        assert_eq!(checksum.algo, ChecksumAlgo::Sum8);
        assert_eq!((checksum.start, checksum.end, checksum.target), (5, 65, 4));
        assert_eq!(profile.response.level.offset, 41);
        assert_eq!(profile.response.level.mask, Some(0x7F));
        assert_eq!(profile.response.charging.offset, Some(41));
        assert_eq!(profile.response.charging.mask, Some(0x80));
        assert!(profile.response.charging.nonzero);
        let models = crate::battery::models::load(&table);
        for id in ["mchose-g87-v2", "mchose-k87s", "mchose-k99-v3"] {
            let model = &models[id];
            assert_eq!(model.profile, profile.id, "{id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "3837" && known.pid == "3033"),
                "{id}"
            );
        }
    }

    #[test]
    fn mchose_0x0900_keyboard_profile_uses_ff80_without_aa55_handshake() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-qhw-0900-keyboard"];
        assert_eq!(profile.match_rule.usage_page, 0xFF80);
        assert_eq!(profile.match_rule.usage, Some(0x0001));
        assert_eq!(profile.match_rule.interface, Some(2));
        assert_eq!(
            profile.request.payload,
            vec![0x4D, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x09]
        );
        assert_eq!(profile.request.out_len, Some(64));
        assert_eq!(profile.request.in_len, Some(64));
        assert!(profile.request.steps.is_none(), "不得发送 AA55 握手，避免 1015 重枚举成 1017");
        assert!(
            !table["mchose-a7-v3"]
                .known_ids
                .iter()
                .any(|known| known.vid == "3837" && known.pid == "1015"),
            "3837:1015 已从 mchose-a7-v3 拆出"
        );
    }

    #[test]
    fn community11_virtual_devices_resolve_and_pid_moves_hold() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 虚拟设备：community11 全部 25 条协议的每个 VID:PID 都能被精确认领。
        for id in [
            "nuphy-io",
            "finalmouse-xpanel",
            "keychron-qmk",
            "rog-strix-go",
            "logitech-g735",
            "logitech-g435-0adf",
            "bloody-esignal",
            "scyrox-v12m",
            "areson-25a7",
            "compx-feature-17b",
            "atk-holtek",
            "pmo-rdr-keyboard",
            "turtle-beach-stealth700",
            "atk-mercury",
            "scyrox-v12m-ultra",
            "pressplay-icarus",
            "sinowealth-258a-002f",
            "akko-s9-ultra",
            "vgn-zhouting-pro",
            "skn-qinglong",
            "bytech-20b-keyboard",
            "ikf-linkcodec",
            "bytech-wired",
            "rainy75-v2",
            "wlmouse-gen1-4k",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少协议 {id}"));
            assert!(!profile.known_ids.is_empty(), "{id} 应有 known_ids");
            for known in &profile.known_ids {
                if known.pid.is_empty() {
                    continue;
                }
                let hits = exact_matches(&known.vid, &known.pid, "", &table);
                assert!(
                    hits.iter().any(|hit| hit.id == id),
                    "{id} 应精确认领 {vid}:{pid}",
                    vid = known.vid,
                    pid = known.pid
                );
                assert!(for_ids(&known.vid, &known.pid, "", &table).is_some());
            }
        }
        // 258A:0150 从 mchose-kb-ff04 拆到 Bytech 20B。
        assert_eq!(
            for_ids("258A", "0150", "", &table).map(|p| p.id.as_str()),
            Some("bytech-20b-keyboard")
        );
        assert!(
            !table["mchose-kb-ff04"]
                .known_ids
                .iter()
                .any(|k| k.vid == "258A" && k.pid == "0150")
        );
        // Gen.1 4K PID 不再挂在 wlmouse-beast 上。
        for pid in ["A887", "A888"] {
            assert_eq!(
                for_ids("36A7", pid, "", &table).map(|p| p.id.as_str()),
                Some("wlmouse-gen1-4k"),
                "36A7:{pid}"
            );
            assert!(
                !table["wlmouse-beast"]
                    .known_ids
                    .iter()
                    .any(|k| k.vid == "36A7" && k.pid == pid)
            );
        }
    }

    #[test]
    fn community12_virtual_devices_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, profile) in [
            ("36BC", "0001", "fractal-scape"),
            ("1915", "0728", "waizowl-ogm"),
            ("1915", "07A0", "waizowl-ogm"),
            ("1EA7", "0066", "raigor-mouse"),
            ("32C2", "0027", "havit-dexp-ff0f"),
            ("04F3", "026F", "elan-000a-passive"),
            ("260D", "0042", "dareu-togran"),
            ("260D", "1131", "dareu-togran"),
            ("3434", "0440", "keychron-nape"),
            ("0951", "1718", "hyperx-cloud2-kingston"),
            ("047F", "02EE", "poly-bt600"),
            ("2717", "5111", "xiaomi-mouse2"),
            ("2E3C", "00A6", "royal-kludge-mg6pro"),
            ("331A", "502D", "niceboy-zircon"),
            ("249A", "5C2F", "ajazz-5c2f"),
            ("03F0", "028E", "hyperx-pulsefire-wireless"),
            ("0951", "16E1", "hyperx-pulsefire-wireless"),
            ("1532", "051E", "razer-avnera-headset"),
            ("1532", "0536", "razer-avnera-headset"),
            ("1532", "053C", "razer-barracuda-2-4"),
            ("1532", "056B", "razer-kraken-v4"),
            ("1532", "056C", "razer-kraken-v4"),
            ("9886", "0062", "astro-a30-f2"),
            ("0B05", "18D7", "rog-strix-go-wired"),
            ("047F", "02E6", "poly-bt600"),
            ("1E7D", "2C8E", "roccat-kone-pro-air"),
            ("1E7D", "2C92", "roccat-kone-pro-air"),
            ("1E7D", "2CB6", "roccat-kone-xp-air"),
            ("1E7D", "3A3F", "roccat-syn-max-air"),
            ("1532", "006F", "razer-90b-feature"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn community12_batch2_virtual_devices_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, profile) in [
            ("0ECB", "2125", "jbl-quantum-hidv3"),
            ("093A", "EB01", "ninjutso-ten-sora3"),
            ("093A", "E020", "ninjutso-ten-sora3"),
            ("093A", "E010", "ninjutso-ten-sora3"),
            ("093A", "EB02", "ninjutso-ten-sora3"),
            ("1915", "AC1C", "sprime-pm1"),
            ("1915", "AC11", "sprime-pm1"),
            ("3710", "3406", "pulsar-fusion2"),
            ("3710", "5403", "pulsar-fusion2"),
            ("3710", "5404", "pulsar-fusion2"),
            ("3710", "5405", "pulsar-b4"),
            ("3710", "7401", "pulsar-b4"),
            ("395A", "0004", "scyrox-v12l-v8s"),
            ("395A", "000E", "scyrox-v12l-v8s"),
            ("2DC8", "202E", "8bitdo-retro87"),
            ("2DC8", "2028", "8bitdo-retro87"),
            ("3537", "100E", "gamesir-sapjoy"),
            ("3537", "103E", "gamesir-sapjoy"),
            ("3537", "1050", "gamesir-sapjoy"),
            ("258A", "0136", "eweadn-a5pro"),
            ("258A", "0138", "eweadn-a5pro"),
            ("258A", "00FD", "bytech-wired"),
            ("0B05", "1963", "asus-tuf-h3"),
            ("352F", "040E", "maono-microphone"),
            ("352F", "041A", "maono-microphone"),
            ("3434", "0A50", "keychron-k5max"),
            ("3434", "0EA0", "keychron-k10he"),
            ("3434", "1260", "keychron-nape"),
            ("24AE", "4824", "rapoo-v700diy-passive"),
            ("260D", "2033", "dareu-eh925-passive"),
            ("391D", "0003", "vgn-siren-v2"),
            ("391D", "0010", "vgn-siren-v2"),
            ("249A", "5C2E", "valkyrie-vk-m3-lite-wired"),
            ("1915", "0746", "orbital-pathfinder"),
            ("1915", "0747", "orbital-pathfinder"),
            ("1915", "2346", "rawm-mouse"),
            ("10F5", "229B", "turtle-beach-stealth-pro"),
            ("10F5", "229E", "turtle-beach-stealth-pro"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn community12_all_known_ids_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(table.len(), 349, "内置协议总数应为 349（原 342 + COMMUNITY15 7 条）");
        // 虚拟设备全量清点：43 条新协议的每个 known_id 都必须被精确认领，不做抽样。
        let ids = [
            "fractal-scape",
            "waizowl-ogm",
            "raigor-mouse",
            "havit-dexp-ff0f",
            "elan-000a-passive",
            "dareu-togran",
            "keychron-nape",
            "hyperx-cloud2-kingston",
            "poly-bt600",
            "xiaomi-mouse2",
            "royal-kludge-mg6pro",
            "niceboy-zircon",
            "ajazz-5c2f",
            "hyperx-pulsefire-wireless",
            "astro-a30-f2",
            "razer-avnera-headset",
            "razer-barracuda-2-4",
            "razer-kraken-v4",
            "rog-strix-go-wired",
            "roccat-kone-pro-air",
            "roccat-kone-xp-air",
            "roccat-syn-max-air",
            "razer-barracuda-x-2022-ys",
            "jbl-quantum-hidv3",
            "ninjutso-ten-sora3",
            "sprime-pm1",
            "pulsar-fusion2",
            "pulsar-b4",
            "scyrox-v12l-v8s",
            "8bitdo-retro87",
            "gamesir-sapjoy",
            "eweadn-a5pro",
            "asus-tuf-h3",
            "maono-microphone",
            "keychron-k5max",
            "keychron-k10he",
            "rapoo-v700diy-passive",
            "dareu-eh925-passive",
            "vgn-siren-v2",
            "valkyrie-vk-m3-lite-wired",
            "orbital-pathfinder",
            "rawm-mouse",
            "turtle-beach-stealth-pro",
        ];
        let mut pairs = 0;
        for id in ids {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少协议 {id}"));
            assert!(!profile.known_ids.is_empty(), "{id} 应有 known_ids");
            for known in &profile.known_ids {
                let hits = exact_matches(&known.vid, &known.pid, "", &table);
                assert!(
                    hits.iter().any(|hit| hit.id == id),
                    "{id} 应精确认领 {vid}:{pid}",
                    vid = known.vid,
                    pid = known.pid
                );
                assert!(for_ids(&known.vid, &known.pid, "", &table).is_some());
                pairs += 1;
            }
        }
        assert_eq!(pairs, 192, "community12 及后续 Razer/Kraken/第 12 批增补 + HyperX 线材 + Dareu + Ninjutso + 2.1.4 PID 增补 + astro-a30-f2 0050/004F 共 192 个 VID:PID 对");
    }

    #[test]
    fn community15_and_plan19_device_ids_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, expected) in [
            ("1B1C", "0A73", "corsair-bragi"),
            ("9886", "0050", "astro-a30-f2"),
            ("9886", "004F", "astro-a30-f2"),
            ("3854", "0303", "melgeek-made90-pw"),
            ("0600", "036C", "gamepower-ultima"),
            ("34F0", "5320", "audeze-maxwell"),
            ("34F0", "3311", "audeze-maxwell"),
            ("34F0", "3221", "audeze-maxwell"),
            ("34F0", "3223", "audeze-maxwell"),
            ("3662", "2001", "feature-0x83-generic"),
            ("3662", "2002", "feature-0x83-generic"),
            ("3662", "2003", "feature-0x83-generic"),
            ("3662", "2004", "feature-0x83-generic"),
            ("3662", "2005", "feature-0x83-generic"),
            ("3662", "2006", "feature-0x83-generic"),
            ("3662", "2007", "feature-0x83-generic"),
            ("3662", "2008", "feature-0x83-generic"),
            ("3662", "200A", "feature-0x83-generic"),
            ("3662", "200B", "feature-0x83-generic"),
            ("3662", "2011", "compx-report8"),
            ("3662", "2012", "compx-report8"),
            ("33E4", "3619", "g-wolves-3619-wired"),
            ("20BC", "5191", "betop-kp20-eb"),
            ("373E", "0054", "lunafury-type33evo"),
            ("373E", "0084", "lunafury-type33evo"),
            ("3654", "4255", "dailing-g4"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(expected),
                "{vid}:{pid}"
            );
        }

        // AULA F99 非 Pro：与 Pro 共用 3554:FA09，按 ACK 型号码 0x00A4 分流；Pro 保持 344 不动。
        let pro = &table["aula-f99"];
        let nonpro = &table["aula-f99-nonpro"];
        assert_eq!(pro.model_code, Some(344));
        assert_eq!(nonpro.model_code, Some(164));
        assert_eq!(nonpro.request.payload, pro.request.payload);
        assert_eq!(nonpro.request.transport, Transport::WriteRead);
        assert!(nonpro.known_ids.iter().any(|known| known.vid == "3554" && known.pid == "FA09"));
        assert_eq!(
            for_ids("38A6", "2712", "", &table).map(|profile| profile.id.as_str()),
            Some("aula-f99")
        );

        let corsair = &table["corsair-bragi"];
        assert!(corsair.known_ids.iter().any(|known| known.vid == "1B1C" && known.pid == "0A73"));
        assert_eq!(corsair.sampling.total_timeout_s, 12.0);

        let gamepower = &table["gamepower-ultima"];
        assert_eq!(gamepower.request.payload, vec![0x55, 0x65, 0x01]);
        assert_eq!(gamepower.match_rule.usage_page, 0xFF02);
        assert_eq!(gamepower.match_rule.usage, Some(0x0002));
        assert_eq!(gamepower.response.status.offset, Some(3));
        assert_eq!(gamepower.response.status.ok_values, vec![2, 3, 4]);
        assert_eq!(gamepower.response.level.offset, 2);
        assert_eq!(gamepower.response.charging.offset, Some(3));
        assert_eq!(gamepower.response.charging.when_charging, Some(3));

        let dailing = &table["dailing-g4"];
        assert_eq!(dailing.request.payload, vec![0x00, 0x55, 0x65, 0x01]);
        assert_eq!(dailing.match_rule.usage_page, 0xFF02);
        assert_eq!(dailing.match_rule.usage, Some(0x0002));
        assert!(dailing.request.read_matching);
        assert_eq!(dailing.response.status.offset, Some(3));
        assert_eq!(dailing.response.status.ok_values, vec![2, 3, 4]);
        assert_eq!(dailing.response.charging.when_charging_any, vec![3, 4]);

        let melgeek = &table["melgeek-made90-pw"];
        assert_eq!(melgeek.request.transport, Transport::Passive);
        assert!(melgeek.request.payload.is_empty());
        assert_eq!(melgeek.request.in_len, Some(65));
        assert_eq!(melgeek.match_rule.interface, Some(2));
        assert_eq!(melgeek.response.exact_length, Some(65));
        assert_eq!(melgeek.response.level.offset, 11);
        assert_eq!(melgeek.response.charging.offset, None);
        assert_eq!(melgeek.response.min_length, 65);
        assert!(melgeek.response.markers.contains(&(9, 1)));
        assert!(melgeek.response.markers.contains(&(10, 10)));
        assert_eq!(melgeek.passive.map(|passive| passive.stale_after_s), Some(30.0));

        let gwolves = &table["g-wolves-3619-wired"];
        assert_eq!(gwolves.request.transport, Transport::WriteRead);
        assert_eq!(
            gwolves.request.payload,
            vec![0x08, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49]
        );
        assert_eq!(gwolves.request.out_len, Some(17));
        assert_eq!(gwolves.request.in_len, Some(17));
        assert_eq!(gwolves.match_rule.usage_page, 0xFF02);
        assert_eq!(gwolves.match_rule.usage, Some(0x0002));
        assert_eq!(gwolves.match_rule.interface, Some(1));
        assert_eq!(gwolves.response.level.offset, 6);
        assert_eq!(gwolves.response.level.min, 1);
        assert_eq!(gwolves.response.charging.offset, Some(7));
        assert!(gwolves.response.checksum.is_some());

        let betop = &table["betop-kp20-eb"];
        assert_eq!(betop.request.payload, vec![0x02, 0x15]);
        assert_eq!(betop.request.out_len, Some(64));
        assert_eq!(betop.request.in_len, Some(64));
        assert_eq!(betop.match_rule.usage_page, 0x00FF);
        assert_eq!(betop.match_rule.usage, Some(0x0003));
        assert_eq!(betop.response.level.offset, 2);
        assert_eq!(betop.response.level.min, 1);
        assert_eq!(betop.response.charging.offset, Some(4));
        assert_eq!(betop.response.charging.mask, Some(0x0F));
        assert_eq!(betop.response.markers, vec![(0, 2), (1, 21)]);

        let lunafury = &table["lunafury-type33evo"];
        assert_eq!(lunafury.request.transport, Transport::FeatureWriteRead);
        assert_eq!(lunafury.request.out_len, Some(65));
        assert_eq!(lunafury.request.in_len, Some(65));
        assert_eq!(lunafury.request.payload.len(), 65);
        assert_eq!(
            &lunafury.request.payload[..7],
            &[0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x83]
        );
        assert_eq!(lunafury.response.any_markers.len(), 2);
        assert_eq!(
            lunafury
                .response
                .level
                .anchor
                .as_ref()
                .map(|anchor| (anchor.pattern.clone(), anchor.offset)),
            Some((vec![0x83], 2))
        );
        assert_eq!(
            lunafury
                .response
                .charging
                .anchor
                .as_ref()
                .map(|anchor| (anchor.pattern.clone(), anchor.offset)),
            Some((vec![0x83], 1))
        );
        assert!(lunafury.known_ids.iter().any(|known| known.pid == "0054"));
        assert!(lunafury.known_ids.iter().any(|known| known.pid == "0084"));

        let astro = &table["astro-a30-f2"];
        for pid in ["0050", "004F"] {
            assert!(
                astro.known_ids.iter().any(|known| known.vid == "9886" && known.pid == pid),
                "{pid}"
            );
        }
        let pwnage = &table["feature-0x83-generic"];
        for pid in [
            "2001", "2002", "2003", "2004", "2005", "2006", "2007", "2008", "200A", "200B",
        ] {
            assert!(
                pwnage.known_ids.iter().any(|known| known.vid == "3662" && known.pid == pid),
                "{pid}"
            );
        }
        let compx = &table["compx-report8"];
        assert!(compx.known_ids.iter().any(|known| {
            known.vid == "3662" && known.pid == "2012" && known.wired_pid == "2011"
        }));
    }

    #[test]
    fn original_builtin_blocks_still_load_without_expansion() {
        let mut table = HashMap::new();
        let mut errors = Vec::new();
        for text in [BUILTIN_JSON, COMMUNITY_JSON, COMMUNITY2_JSON] {
            let Value::Object(map) =
                serde_json::from_str::<Value>(text).expect("valid builtin JSON")
            else {
                panic!("builtin JSON root must be an object");
            };
            for (id, raw) in map {
                match normalize(&raw, "builtin-snapshot", &id) {
                    Ok(profile) => {
                        table.insert(profile.id.clone(), profile);
                    }
                    Err(error) => errors.push(error),
                }
            }
        }
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(table.len(), 98);
        assert_eq!(table["vxe-v3-nk"].id, "vxe-v3-nk");
        assert_eq!(table["atk-a87-pro"].id, "atk-a87-pro");
        assert_eq!(table["compx-ff02-17b"].id, "compx-ff02-17b");
        assert_eq!(table["raptoo-vt-passive"].id, "raptoo-vt-passive");
    }

    /// 原始 98 条的逐字段历史快照：任何字段变化都会被拦下。
    /// 确认改动无误后设 `VXE_UPDATE_SNAPSHOT=1` 重新生成
    /// `tests/golden/builtin-98-profiles.json`。
    #[test]
    fn original_builtin_98_profiles_match_the_historical_snapshot() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/builtin-98-profiles.json");
        // 原始 98 条 = 前三个内置块（BUILTIN + COMMUNITY + COMMUNITY2）。
        let mut table = HashMap::new();
        let mut errors = Vec::new();
        for text in [BUILTIN_JSON, COMMUNITY_JSON, COMMUNITY2_JSON] {
            let Value::Object(map) =
                serde_json::from_str::<Value>(text).expect("valid builtin JSON")
            else {
                panic!("builtin JSON root must be an object");
            };
            for (id, raw) in map {
                match normalize(&raw, "builtin-snapshot", &id) {
                    Ok(profile) => {
                        table.insert(profile.id.clone(), profile);
                    }
                    Err(error) => errors.push(error),
                }
            }
        }
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(table.len(), 98, "原始内置块应保持 98 条");
        let mut sorted: Vec<(&String, &Profile)> = table.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        // 直接序列化结构体（字段声明序），不要过 `serde_json::Value`：
        // 键序否则会随工作区 serde_json/preserve_order 特性合并而变。
        let mut parts = Vec::with_capacity(sorted.len());
        for (id, profile) in sorted {
            parts.push(format!(
                "# {id}\n{}",
                serde_json::to_string_pretty(profile).expect("profile 可序列化")
            ));
        }
        let current = parts.join("\n\n");
        if std::env::var_os("VXE_UPDATE_SNAPSHOT").is_some() {
            std::fs::create_dir_all(path.parent().expect("快照目录")).unwrap();
            std::fs::write(&path, &current).unwrap();
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!(
                "缺少快照基线 {}：{error}（首次生成请设 VXE_UPDATE_SNAPSHOT=1）",
                path.display()
            )
        });
        if current != expected {
            let current_lines: Vec<&str> = current.lines().collect();
            let expected_lines: Vec<&str> = expected.lines().collect();
            let first = current_lines
                .iter()
                .zip(expected_lines.iter())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| current_lines.len().min(expected_lines.len()));
            panic!(
                "原始 98 条 profile 有字段变化（首个差异在第 {first} 行）\n当前: {:?}\n基线: {:?}\n确认无误后设 VXE_UPDATE_SNAPSHOT=1 重新生成",
                current_lines.get(first),
                expected_lines.get(first)
            );
        }
    }

    #[test]
    fn loads_builtin_and_community_profiles() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            table.len(),
            349,
            "57 builtin + 17 community + 24 community2 + 7 community3 + 22 community4 + 15 community5 + 10 community6 + 19 community7 + 13 community8 + 12 community9 + 4 community10 + 27 community11 + 43 community12 + 40 community13 + 32 community14 + 7 community15"
        );
        assert!(table.contains_key("mchose-kb-ff04"));
        assert!(table.contains_key("nzxt-lift-elite"));
        assert_eq!(
            table["raptoo-vt-passive"].request.transport,
            Transport::Passive
        );
        assert!(table["raptoo-vt-passive"].passive.is_some());
        assert_eq!(
            for_ids("373B", "1031", "", &table).map(|profile| profile.id.as_str()),
            Some("atk-f1-family")
        );
        assert_eq!(
            for_ids("1E71", "2101", "", &table).map(|profile| profile.id.as_str()),
            Some("nzxt-lift-elite")
        );
    }

    #[test]
    fn batch_2026_12_14_new_ids_resolve_to_their_profiles() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, profile) in [
            ("3554", "F509", "compx-report8"),
            ("391D", "1A18", "vgn-hub-ldms"),
            ("391D", "1A03", "vgn-hub-yongjiaxin"),
            ("372E", "10AD", "vgn-hub-king"),
            ("3537", "1035", "gamesir-report12-f2"),
            ("3537", "10B7", "gamesir-report12-0b"),
            ("3537", "10BD", "gamesir-ff7a"),
            ("9886", "002C", "astro-gen4"),
            ("046D", "0B0B", "astro-a50-gen5"),
            ("046A", "00EA", "cherry-mx30s"),
            ("248D", "5B5F", "aula-sc580se"),
            ("38A6", "28F9", "aula-x5"),
            ("3434", "D026", "keychron-link-km"),
            ("24AE", "185A", "raptoo-7b-passive"),
            ("24AE", "1417", "raptoo-vt-passive"),
            ("0DB0", "9E22", "msi-versa-300"),
            ("17EF", "61B7", "lenovo-legion-m6x-pro"),
            ("17EF", "61E0", "lenovo-legion-m6x-pro-8k"),
            ("3142", "00C3", "fifine-ht6"),
            ("0B0E", "2E50", "jabra-link-390"),
            ("0ECB", "205C", "jbl-quantum-hidv1"),
            ("28DE", "1304", "steam-controller-2026"),
            ("28DE", "1142", "steam-controller-2015"),
            ("0955", "7214", "nvidia-shield-controller"),
            ("0171", "0419", "amazon-luna-controller"),
            ("1532", "00A5", "razer-90b-feature"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn request_access_parses_and_defaults() {
        let raw = json!({"id": "t", "request": {"transport": "feature_read", "access": "zero"}});
        assert_eq!(
            normalize(&raw, "test", "t").unwrap().request.access,
            Access::Zero
        );

        // 缺失时默认读写，兼容现有全部协议。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}});
        assert_eq!(
            normalize(&raw, "test", "t").unwrap().request.access,
            Access::Write
        );
    }

    #[test]
    fn request_access_rejects_unknown() {
        let raw = json!({"id": "t", "request": {"transport": "write_read", "access": "admin"}});
        assert!(normalize(&raw, "test", "t").is_err());
    }

    #[test]
    fn request_steps_parse_in_order() {
        let raw = json!({
            "id": "t",
            "request": {
                "transport": "write_read",
                "steps": [
                    {"action": "set_feature", "payload_hex": "11 06", "wait_ms": 30},
                    {"action": "get_feature", "in_len": 65, "wait_ms": 0,
                     "expect": [[0, 17], [1, 6]]},
                    {"action": "write", "payload_hex": "CC 12 09", "optional": true,
                     "when": "level_missing"},
                    {"action": "read", "in_len": 64, "optional": true, "when": "level_known"}
                ]
            }
        });
        let steps = normalize(&raw, "test", "t").unwrap().request.steps.unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].action, StepAction::SetFeature);
        assert_eq!(steps[0].payload, vec![0x11, 0x06]);
        assert_eq!(steps[0].wait_ms, 30);
        assert!(!steps[0].optional);
        assert_eq!(steps[0].when, None);
        assert_eq!(steps[1].action, StepAction::GetFeature);
        assert_eq!(steps[1].in_len, Some(65));
        assert_eq!(steps[1].expect, vec![(0, 17), (1, 6)]);
        assert!(steps[2].optional);
        assert_eq!(steps[2].when, Some(StepCondition::LevelMissing));
        assert!(steps[3].optional);
        assert_eq!(steps[3].when, Some(StepCondition::LevelKnown));
    }

    #[test]
    fn request_steps_reject_bad_input() {
        // 未知动作。
        let raw = json!({"id": "t", "request": {"transport": "write_read",
            "steps": [{"action": "teleport"}]}});
        assert!(normalize(&raw, "test", "t").is_err());
        // 缺动作。
        let raw = json!({"id": "t", "request": {"transport": "write_read",
            "steps": [{"payload_hex": "00"}]}});
        assert!(normalize(&raw, "test", "t").is_err());
        // 空数组。
        let raw = json!({"id": "t", "request": {"transport": "write_read", "steps": []}});
        assert!(normalize(&raw, "test", "t").is_err());
        // wait_ms 越界。
        let raw = json!({"id": "t", "request": {"transport": "write_read",
            "steps": [{"action": "read", "wait_ms": 999999}]}});
        assert!(normalize(&raw, "test", "t").is_err());
        // when 只接受 level_missing / level_known。
        let raw = json!({"id": "t", "request": {"transport": "write_read",
            "steps": [{"action": "read", "when": "always"}]}});
        assert!(normalize(&raw, "test", "t").is_err());
    }

    #[test]
    fn anchor_parses_and_defaults_to_none() {
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"min_length": 4,
            "level": {"offset": 0, "anchor": {"pattern": "02 25", "offset": 1}}}});
        let anchor = normalize(&raw, "test", "t").unwrap().response.level.anchor;
        assert_eq!(
            anchor,
            Some(Anchor {
                pattern: vec![0x02, 0x25],
                offset: 1
            })
        );

        // 没有 anchor 时保持 None，读取层继续用静态 offset。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"min_length": 4, "level": {"offset": 6}}});
        assert!(
            normalize(&raw, "test", "t")
                .unwrap()
                .response
                .level
                .anchor
                .is_none()
        );
    }

    #[test]
    fn anchor_rejects_bad_input() {
        // pattern 缺失。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"level": {"offset": 0, "anchor": {"offset": 1}}}});
        assert!(normalize(&raw, "test", "t").is_err());
        // pattern 为空。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"level": {"offset": 0,
            "anchor": {"pattern": "", "offset": 1}}}});
        assert!(normalize(&raw, "test", "t").is_err());
        // offset 越界。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"level": {"offset": 0,
            "anchor": {"pattern": "02", "offset": 999}}}});
        assert!(normalize(&raw, "test", "t").is_err());
    }

    #[test]
    fn any_markers_are_or_of_and_groups() {
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"min_length": 2,
            "any_markers": [[[0, 1], [1, 2]], [[0, 4]]]}});
        let groups = normalize(&raw, "test", "t").unwrap().response.any_markers;
        assert_eq!(groups, vec![vec![(0, 1), (1, 2)], vec![(0, 4)]]);

        // 缺失时为空，行为与现在一致（只有 AND 语义的 markers）。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"min_length": 2}});
        assert!(
            normalize(&raw, "test", "t")
                .unwrap()
                .response
                .any_markers
                .is_empty()
        );
    }

    #[test]
    fn any_markers_reject_bad_input() {
        // 空组没有意义。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"any_markers": [[]]}});
        assert!(normalize(&raw, "test", "t").is_err());
        // 元素不是 [offset, value]。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"any_markers": [[[0]]]}});
        assert!(normalize(&raw, "test", "t").is_err());
        // offset 越界。
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "response": {"any_markers": [[[999, 1]]]}});
        assert!(normalize(&raw, "test", "t").is_err());
    }

    #[test]
    fn min_interval_parses_and_defaults_to_none() {
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "sampling": {"min_interval_s": 300}});
        assert_eq!(
            normalize(&raw, "test", "t")
                .unwrap()
                .sampling
                .min_interval_s,
            Some(300)
        );

        let raw = json!({"id": "t", "request": {"transport": "feature_read"}});
        assert_eq!(
            normalize(&raw, "test", "t")
                .unwrap()
                .sampling
                .min_interval_s,
            None
        );
    }

    #[test]
    fn min_interval_rejects_out_of_range() {
        let raw = json!({"id": "t", "request": {"transport": "feature_read"}, "sampling": {"min_interval_s": 999999}});
        assert!(normalize(&raw, "test", "t").is_err());
    }

    #[test]
    fn read_matching_profiles_require_response_validation_or_nonzero_level() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let mut unvalidated: Vec<&str> = table
            .values()
            .filter(|profile| {
                let response = &profile.response;
                profile.request.read_matching
                    && response.markers.is_empty()
                    && response.any_markers.is_empty()
                    && response.status.offset.is_none()
                    && response.checksum.is_none()
                    && response.level.min <= 0
            })
            .map(|profile| profile.id.as_str())
            .collect();
        unvalidated.sort_unstable();
        assert!(
            unvalidated.is_empty(),
            "read_matching 协议缺少回包校验且允许 0: {unvalidated:?}"
        );
    }

    #[test]
    fn eweadn_x87_uses_the_validated_sonix_frame() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let eweadn = &table["eweadn-x87"];
        let sonix = &table["sonix-keyboard"];
        assert_eq!(eweadn.request, sonix.request);
        assert_eq!(eweadn.response, sonix.response);
        assert_eq!(eweadn.match_rule, sonix.match_rule);
        assert_eq!(eweadn.response.level.min, 1);
        assert_eq!(eweadn.response.level.offset, 4);
        assert_eq!(eweadn.response.status.offset, Some(1));
        assert_eq!(eweadn.response.status.ok_values, vec![32]);
        assert_eq!(sonix.response.status.offset, Some(1));
        assert_eq!(sonix.response.status.ok_values, vec![32]);
        assert_eq!(
            for_ids("0C45", "FEFE", "", &table).map(|profile| profile.id.as_str()),
            Some("eweadn-x87")
        );
    }

    #[test]
    fn vxe_v3_nk_claims_vxe_and_atk_u2_ids() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, wired) in [
            ("373B", "10C9", ""),
            ("373B", "10C7", ""),
            ("373B", "111A", ""),
            ("373B", "126C", ""),
        ] {
            assert_eq!(
                for_ids(vid, pid, wired, &table).map(|profile| profile.id.as_str()),
                Some("vxe-v3-nk"),
                "{vid}:{pid} {wired}"
            );
        }
        let profile = &table["vxe-v3-nk"];
        assert!(profile.known_ids.iter().any(|known| {
            known.vid == "373B" && known.pid == "111A" && known.wired_pid.is_empty()
        }));
        assert!(profile.known_ids.iter().any(|known| {
            known.vid == "373B" && known.pid == "126C" && known.wired_pid.is_empty()
        }));
        assert!(profile.notes.contains("来源"));
        assert!(profile.notes.contains("未实机验证"));
    }

    #[test]
    fn flydigi_ids_resolve_to_their_narrowed_profiles() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            for_ids("37D7", "2501", "", &table).map(|profile| profile.id.as_str()),
            Some("flydigi-apex5")
        );
        assert_eq!(
            for_ids("37D7", "2502", "", &table).map(|profile| profile.id.as_str()),
            Some("flydigi-new")
        );
        let apex6 = &table["flydigi-apex6"];
        assert_eq!(
            for_ids("37D7", "2401", "", &table).map(|profile| profile.id.as_str()),
            Some("flydigi-apex6")
        );
        assert_eq!(apex6.known_ids.len(), 1);
        assert_eq!(apex6.known_ids[0].pid, "2401");
        assert_eq!(apex6.response.markers, vec![(0, 0x5A), (1, 0xA5), (2, 0x01)]);
    }

    #[test]
    fn community4_active_profiles_parse_and_carry_sources() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "logitech-g325",
            "logitech-centurion",
            "razer-blackshark-v3",
            "corsair-void-legacy",
            "audeze-maxwell",
            "akg-n9-hybrid",
            "sony-inzone-h9-ii",
            "angry-miao-am-infinity",
            "thunderobot-ml903",
            "mojhon-gale2",
            "lofree-flow",
            "jd-keychron-link-km",
            "ajazz-ak820-max-plus",
            "sonix-keyboard",
            "evision-keyboard",
            "aula-f75-f87pro",
            "eweadn-x87",
            "hecate-g5-max",
            "vgn-y2",
            "mchose-gmouse",
            "beitop-kp-series",
            "flydigi-apex6",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少 {id}"));
            assert_eq!(profile.request.transport, Transport::WriteRead, "{id}");
            // 每条 notes 必须写来源与未实机验证标注。
            assert!(profile.notes.contains("来源"), "{id} 缺来源");
            assert!(
                profile.notes.contains("未实机验证"),
                "{id} 缺未实机验证标注"
            );
        }
    }

    #[test]
    fn multi_step_frame_indices_fit_read_steps_and_reject_bad_profiles() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (id, profile) in &table {
            let reads = profile
                .request
                .steps
                .as_ref()
                .map(|steps| {
                    steps
                        .iter()
                        .filter(|step| matches!(step.action, StepAction::Read | StepAction::GetFeature))
                        .count()
                })
                .unwrap_or(0);
            if let Some(frame) = profile.response.level.frame {
                assert!(usize::from(frame) < reads, "{id} level.frame={frame} reads={reads}");
            }
            if let Some(fallback) = &profile.response.level.fallback
                && let Some(frame) = fallback.frame
            {
                assert!(
                    usize::from(frame) < reads,
                    "{id} level.fallback.frame={frame} reads={reads}"
                );
            }
            if let Some(frame) = profile.response.charging.frame {
                assert!(usize::from(frame) < reads, "{id} charging.frame={frame} reads={reads}");
            }
        }
        assert_eq!(table["razer-90b-feature"].response.level.frame, Some(0));
        assert_eq!(table["razer-90b-feature"].response.charging.frame, Some(1));
        let pelta = &table["asus-rog-pelta"];
        assert_eq!(pelta.request.steps.as_ref().map(Vec::len), Some(6));
        assert_eq!(pelta.response.level.frame, Some(0));
        assert_eq!(
            pelta.response.level.fallback,
            Some(LevelFallback {
                offset: 5,
                frame: Some(1)
            })
        );
        assert_eq!(pelta.response.charging.frame, Some(2));
        let raw = json!({
            "id": "bad-frame",
            "request": {"transport": "write_read", "steps": [
                {"action": "read", "in_len": 8}
            ]},
            "response": {"min_length": 2, "level": {"offset": 1, "frame": 1}}
        });
        let error = normalize(&raw, "test", "bad-frame").unwrap_err();
        assert!(error.contains("超出读步骤数"), "{error}");
        let raw = json!({
            "id": "bad-fallback-frame",
            "request": {"transport": "write_read", "steps": [
                {"action": "read", "in_len": 8}
            ]},
            "response": {"min_length": 2, "level": {"offset": 1, "frame": 0,
                "fallback": {"offset": 2, "frame": 1}}}
        });
        let error = normalize(&raw, "test", "bad-fallback-frame").unwrap_err();
        assert!(error.contains("fallback.frame=1 超出读步骤数"), "{error}");
    }

    #[test]
    fn community5_feature_profiles_parse_and_carry_sources() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "razer-90b-feature",
            "mchose-a5-ax5-legacy",
            "mchose-a7-compatible",
            "mchose-a7-v2-feature",
            "mchose-v2-protocol",
            "langtu-m8led",
            "endgame-gear",
            "glorious-model-o2",
            "hitscan-hyperlight-x",
            "lamzu-inca",
            "rongyuan-keyboard-2",
            "epos-h3pro",
            "alienware-pro-wireless",
            "valkyrie-vk",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少 {id}"));
            assert!(profile.notes.contains("来源"), "{id} 缺来源");
            assert!(
                profile.notes.contains("未实机验证"),
                "{id} 缺未实机验证标注"
            );
        }
        // 雷蛇 90B 必须零权限 + 5 分钟最小间隔，否则会反复唤醒鼠标。
        let razer = &table["razer-90b-feature"];
        assert_eq!(razer.request.access, Access::Zero);
        assert_eq!(razer.sampling.min_interval_s, Some(300));
        // 狼途走三步握手。
        assert_eq!(
            table["langtu-m8led"].request.steps.as_ref().unwrap().len(),
            3
        );
    }

    #[test]
    fn razer_90b_feature_gates_by_feature_len_and_resolves_se_and_v4_pids() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 雷蛇 90B 按 Feature 长度 91 匹配，不限定 usage page：
        // 真机 Viper V3 Pro SE 0001:0002、Viper V4 Pro 000C:0001 都没有 FF00:0001。
        let razer = &table["razer-90b-feature"];
        assert!(razer.match_rule.ignore_usage_page);
        assert_eq!(razer.match_rule.feature_len, Some(91));
        for pid in ["00DE", "00DF", "00E5", "00E6"] {
            assert_eq!(
                for_ids("1532", pid, "", &table).map(|profile| profile.id.as_str()),
                Some("razer-90b-feature"),
                "1532:{pid}"
            );
            assert!(
                razer
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1532" && known.pid == pid),
                "razer-90b-feature 缺 1532:{pid}"
            );
        }
    }

    #[test]
    fn community6_profiles_parse_and_carry_sources() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "corsair-bragi",
            "incott-g23",
            "aula-hero68-air",
            "mchose-hub-wireless",
            "mchose-hub-wired",
            "mchose-invert-generic",
            "darmoshark-telink",
            "cherry-pixiu75",
            "inphic-in9",
            "feature-0x83-generic",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少 {id}"));
            assert!(profile.notes.contains("来源"), "{id} 缺来源");
            assert!(
                profile.notes.contains("未实机验证"),
                "{id} 缺未实机验证标注"
            );
        }
        // 狼蛛 HERO 68 Air 走四步握手（两次写 + 两次读）。
        assert_eq!(
            table["aula-hero68-air"]
                .request
                .steps
                .as_ref()
                .unwrap()
                .len(),
            4
        );
        // 0x83 通用帧靠 anchor 定位标记再取其后两字节。
        assert!(
            table["feature-0x83-generic"]
                .response
                .level
                .anchor
                .is_some()
        );
        assert!(
            table["feature-0x83-generic"]
                .response
                .charging
                .anchor
                .is_some()
        );
    }

    #[test]
    fn community3_passive_profiles_are_zero_write() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "rapoo-vt3pro-passive",
            "jbl-quantum-passive",
            "sony-pulse-passive",
            "dualsense-usb-passive",
            "dualshock4-usb-passive",
            "eightbitdo-passive",
            "mchose-a7v2-input-passive",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少 {id}"));
            assert_eq!(profile.request.transport, Transport::Passive, "{id}");
            assert!(profile.passive.is_some(), "{id} 缺 passive 参数");
            assert!(
                profile.request.payload.is_empty(),
                "{id} 被动协议不应带查询帧"
            );
        }
    }

    #[test]
    fn builtin_loads_are_independent_deep_clones() {
        let expected = builtin_profiles().clone();
        assert!(std::ptr::eq(builtin_profiles(), builtin_profiles()));
        let (mut first, mut errors) = load(&[]);
        let profile = first.get_mut(DEFAULT_PROFILE).unwrap();
        profile.vendor.push_str(" changed");
        profile.known_ids.clear();
        profile.request.payload.push(0xAB);
        profile.response.markers.push((0, 0xCD));
        errors.push(ProfileError::new("local", "not cached"));
        let second = load(&[]);
        assert_ne!(first[DEFAULT_PROFILE], second.0[DEFAULT_PROFILE]);
        assert_eq!(second, expected);
        first.clear();
        assert_eq!(load(&[]), expected);
    }

    struct TempProfiles(PathBuf);

    impl TempProfiles {
        fn new() -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "vxe-profile-cache-test-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempProfiles {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn external_profiles_remain_live_ordered_and_do_not_pollute_builtins() {
        let baseline = load(&[]);
        let temp = TempProfiles::new();
        let parent = temp.0.join("parent");
        let local = temp.0.join("local");
        std::fs::create_dir(&parent).unwrap();
        std::fs::create_dir(&local).unwrap();
        let dirs = vec![local.clone(), parent.clone()];
        let write = |path: &Path, value: Value| {
            std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
        };
        let raw = |label: &str| {
            serde_json::json!({
                "id": DEFAULT_PROFILE,
                "label": label,
                "request": {"transport": "feature_read"}
            })
        };
        let mut inherited = raw("parent");
        inherited["vendor"] = Value::from("parent vendor");
        inherited["keywords"] = serde_json::json!(["parent", "alias"]);
        write(&parent.join("a.json"), inherited);
        write(&local.join("a.json"), raw("first local"));
        let last = local.join("z.JSON");
        write(&last, raw("last local"));
        let bad = local.join("broken.json");
        std::fs::write(&bad, "{").unwrap();

        let (table, errors) = load(&dirs);
        let profile = &table[DEFAULT_PROFILE];
        assert_eq!(profile.label, "last local");
        assert_eq!(profile.vendor, "parent vendor");
        assert_eq!(profile.keywords, "parent alias");
        assert_eq!(profile.source, last.to_string_lossy());
        assert_eq!(profile.request.transport, Transport::FeatureRead);
        assert!(profile.known_ids.is_empty(), "协议字段仍是整体覆盖");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file, bad.to_string_lossy());
        assert_eq!(load(&dirs), (table, errors), "每次仍返回外置错误");
        let (local_only, _) = load(std::slice::from_ref(&local));
        assert_eq!(
            local_only[DEFAULT_PROFILE].vendor,
            baseline.0[DEFAULT_PROFILE].vendor
        );
        assert_eq!(
            local_only[DEFAULT_PROFILE].keywords,
            baseline.0[DEFAULT_PROFILE].keywords
        );

        let mut disabled = raw("disabled");
        disabled["enabled"] = Value::Bool(false);
        write(&last, disabled);
        assert!(!load(&dirs).0.contains_key(DEFAULT_PROFILE));
        let mut updated = raw("updated");
        updated["vendor"] = Value::from("");
        updated["keywords"] = Value::from("");
        write(&last, updated);
        let (table, _) = load(&dirs);
        assert_eq!(table[DEFAULT_PROFILE].label, "updated");
        assert_eq!(table[DEFAULT_PROFILE].vendor, "其他");
        assert!(table[DEFAULT_PROFILE].keywords.is_empty());

        std::fs::remove_file(&last).unwrap();
        std::fs::remove_file(&bad).unwrap();
        let (table, errors) = load(&dirs);
        assert_eq!(table[DEFAULT_PROFILE].label, "first local");
        assert!(errors.is_empty());
        assert_eq!(load(&[]), baseline);
    }

    /// 旧格式（schema_version=1、只有老字段）的外置协议必须照常加载，
    /// 新增字段全部回落到默认值，且不影响原始内置协议。
    #[test]
    fn external_schema_v1_profile_defaults_new_fields() {
        let temp = TempProfiles::new();
        let legacy = serde_json::json!({
            "id": "legacy-schema-v1-test",
            "schema_version": 1,
            "label": "老格式测试协议",
            "vendor": "测试",
            "known_ids": [{"vid": "1234", "pid": "5678", "wired_pid": ""}],
            "request": {"transport": "feature_read"},
            "response": {"markers": [[0, 1]]},
            "level": {"offset": 5},
            "charging": {"offset": 6}
        });
        std::fs::write(
            temp.0.join("legacy.json"),
            serde_json::to_vec(&legacy).unwrap(),
        )
        .unwrap();
        let (table, errors) = load(std::slice::from_ref(&temp.0));
        assert!(errors.is_empty(), "{errors:?}");
        let profile = table
            .get("legacy-schema-v1-test")
            .expect("外置 schema v1 协议应加载");
        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.request.access, Access::Write, "缺失 access 回落读写");
        assert!(profile.request.steps.is_none(), "缺失 steps 回落 None");
        assert!(
            profile.response.any_markers.is_empty(),
            "缺失 any_markers 回落空"
        );
        assert!(
            profile.response.level.anchor.is_none(),
            "缺失 level.anchor 回落静态 offset"
        );
        assert!(
            profile.response.charging.anchor.is_none(),
            "缺失 charging.anchor 回落静态 offset"
        );
        assert!(
            profile.sampling.min_interval_s.is_none(),
            "缺失 min_interval_s 回落 None"
        );
        assert_eq!(
            builtin_profiles().0.len(),
            349,
            "外置协议不影响内置协议（349 = 98 原始 + 251 新增）"
        );
    }

    #[test]
    fn parses_checksum_and_interface_fields() {
        let raw = serde_json::json!({
            "id": "test-checksum",
            "known_ids": [{"vid": "1234", "pid": "5678"}],
            "match": {"usage_page": "0xFF02", "interface": 2, "collection": 3},
            "request": {
                "transport": "write_read",
                "payload_hex": "00 01 02 03 00",
                "out_len": 5,
                "checksum": {
                    "algo": "sum8", "start": 0, "end": 5, "target": 4,
                    "out": "base_minus", "base": 85, "zero_target": true
                }
            },
            "response": {
                "min_length": 5,
                "checksum": {
                    "algo": "crc16_ccitt_false", "start": 0, "end": 3, "target": 3
                }
            }
        });
        let profile = normalize(&raw, "test", "test-checksum").unwrap();
        assert_eq!(profile.match_rule.interface, Some(2));
        assert_eq!(profile.match_rule.collection, Some(3));
        let checksum = profile.request.checksum.unwrap();
        assert_eq!(checksum.out, ChecksumOut::BaseMinus);
        assert!(profile.response.checksum.is_some());
    }

    #[test]
    fn rejects_bad_checksum_range() {
        let raw = serde_json::json!({
            "id": "bad-checksum",
            "request": {
                "transport": "write_read",
                "payload_hex": "00",
                "checksum": {"algo": "sum8", "start": 4, "end": 2, "target": 0}
            }
        });
        assert!(normalize(&raw, "test", "bad-checksum").is_err());
    }

    #[test]
    fn observed_wired_pid_matches_the_profile_owning_it() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            for_ids("373B", "10C7", "", &table).map(|profile| profile.id.as_str()),
            Some("vxe-v3-nk")
        );
        assert_eq!(
            for_ids("3554", "F5F6", "", &table).map(|profile| profile.id.as_str()),
            Some("scyrox-8k")
        );
    }

    #[test]
    fn issue23_iton_l8_air_profile_resolves_and_keeps_05ac_autodetect() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["iton-l8-air"];
        assert_eq!(profile.request.payload, vec![0xA0, 0x02]);
        assert_eq!(profile.request.out_len, Some(64));
        assert_eq!(profile.request.in_len, Some(64));
        assert_eq!(profile.match_rule.usage_page, 0xFFA0);
        assert_eq!(profile.match_rule.usage, Some(0x0002));
        assert!(profile.match_rule.require_pid_hit);
        assert_eq!(profile.known_ids.len(), 1);
        assert_eq!(profile.known_ids[0].vid, "369B");
        assert_eq!(profile.known_ids[0].pid, "0054");
        assert_eq!(profile.known_ids[0].wired_pid, "0053");
        for pid in ["0054", "0053"] {
            assert_eq!(
                for_ids("369B", pid, "", &table).map(|profile| profile.id.as_str()),
                Some("iton-l8-air"),
                "369B:{pid}"
            );
        }
        // 魔咖 K75 只加型号、不新增全局 profile：05AC:024F 的自动识别结果保持原样。
        assert_eq!(
            for_ids("05AC", "024F", "", &table).map(|profile| profile.id.as_str()),
            Some("aula-f108")
        );
        for id in ["sonix-keyboard", "ganss-gs3104", "aula-f108", "lofree-flow"] {
            assert!(
                table[id]
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "05AC" && known.pid == "024F"),
                "{id}"
            );
        }
        // 北通 鲲鹏 40：既有 20BC:5127 → beitong-kp40d 条目不受影响。
        assert_eq!(
            for_ids("20BC", "5127", "", &table).map(|profile| profile.id.as_str()),
            Some("beitong-kp40d")
        );
    }

    #[test]
    fn plan12_mappings_resolve_and_conflicts_are_cleared() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, expected) in [
            ("1532", "0565", "razer-blackshark-hyperspeed"),
            ("1532", "056E", "razer-blackshark-hyperspeed"),
            ("1532", "0528", "razer-avnera-headset"),
            ("1532", "053A", "razer-barracuda-2-4"),
            ("1532", "0552", "razer-barracuda-x-2022-ys"),
            ("1532", "0555", "razer-headset-64b"),
            ("1532", "0568", "razer-kraken-v4"),
            ("1532", "0588", "razer-kraken-v4"),
            ("1532", "057D", "razer-blackshark-v3x"),
            ("1532", "0A5B", "razer-blackshark-v3x"),
            ("1532", "0A4E", "razer-blackshark-v3"),
            ("1532", "00E6", "razer-90b-feature"),
            ("35BB", "D3F9", "hecate-g5m-pro-dual8k"),
            ("35BB", "D3F8", "hecate-g5m-pro-dual8k"),
            ("35BB", "D3FB", "compx-report8"),
            ("0C45", "FEFC", "aula-hfd-2g4-keyboard"),
            ("36B0", "2003", "pmo-rdr-keyboard"),
            ("25A7", "2420", "akko-hfd-receiver"),
            ("2717", "50FC", "xiaomi-mouse4-pro"),
            ("373B", "108C", "atk-nearlink-evision"),
            ("3654", "5055", "zhuaudio-dailing"),
            ("2F68", "8041", "durgod-k330w-passive"),
            ("0B05", "1C92", "rog-raikiri-2"),
            ("10F5", "2232", "turtle-beach-stealth600"),
            ("248A", "5B4A", "cosmic-byte-orbit"),
            ("4C4A", "4155", "io-graphite-2-pro"),
            ("3710", "5602", "pulsar-es"),
            ("1B1C", "3A41", "scuf-blitzwave"),
            ("36A4", "4001", "gamebooster-gb"),
            ("B832", "0011", "gamebooster-gb"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(expected),
                "{vid}:{pid}"
            );
        }
        assert_eq!(
            for_ids("1532", "053C", "", &table).map(|profile| profile.id.as_str()),
            Some("razer-barracuda-2-4")
        );
        assert!(
            !table["razer-headset-64b"]
                .known_ids
                .iter()
                .any(|known| known.pid == "0565")
        );
        assert!(
            !table["sonix-keyboard"]
                .known_ids
                .iter()
                .any(|known| known.pid == "FEFC")
        );
    }

    #[test]
    fn plan12c_new_profiles_and_batch_ids_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "logitech-pro-x2-lightspeed",
            "ichip-keyboard",
            "semico-keyboard",
            "sonix-keyboard-65b",
            "machenike-l7",
        ] {
            assert!(table.contains_key(id), "缺少新协议 {id}");
        }
        assert_eq!(
            table["logitech-pro-x2-lightspeed"].request.payload,
            vec![0x51, 0x08, 0x00, 0x03, 0x1A, 0x00, 0x03, 0x00, 0x04, 0x0A]
        );
        assert_eq!(table["semico-keyboard"].match_rule.interface, Some(0));
        assert_eq!(table["sonix-keyboard-65b"].match_rule.interface, Some(3));
        assert_eq!(table["machenike-l7"].request.steps.as_ref().unwrap().len(), 2);
        for (vid, pid, expected) in [
            ("37B0", "0048", "lamzu-maya-x"),
            ("3662", "2004", "feature-0x83-generic"),
            ("3662", "2006", "feature-0x83-generic"),
            ("2022", "2865", "feature-0x83-generic"),
            ("2022", "2867", "feature-0x83-generic"),
            ("2022", "2869", "feature-0x83-generic"),
            ("2023", "F038", "feature-0x83-generic"),
            ("3842", "2402", "feature-0x83-generic"),
            ("3842", "2420", "feature-0x83-generic"),
            ("046D", "0AF7", "logitech-pro-x2-lightspeed"),
            ("056D", "C077", "ichip-keyboard"),
            ("1A2C", "A047", "semico-keyboard"),
            ("1A2C", "8FF0", "semico-keyboard"),
            ("0DB0", "CBE2", "semico-keyboard"),
            ("17EF", "61E7", "semico-keyboard"),
            ("0C45", "FEF9", "sonix-keyboard-65b"),
            ("0C45", "FEFA", "sonix-keyboard-65b"),
            ("248A", "FF4C", "machenike-l7"),
            ("248A", "FF4E", "machenike-l7"),
            ("1038", "2255", "steelseries-arctis-nova5"),
            ("1038", "2264", "steelseries-arctis-nova5"),
            ("03F0", "0C8C", "hyperx-cloud2-wireless"),
            ("03F0", "0A8E", "hyperx-stinger-core"),
            ("03F0", "0CBD", "hyperx-pulsefire-haste2"),
            ("3434", "0A80", "keychron-qmk"),
            ("3434", "D033", "keychron-m-series"),
            ("3434", "D05A", "keychron-link-km"),
            ("3434", "D062", "keychron-link-km"),
            ("3367", "1960", "endgame-gear"),
            ("3329", "4BA8", "audeze-maxwell"),
            ("10F5", "5017", "roccat-kone-xp-air"),
            ("054C", "0E4C", "sony-pulse-passive"),
            ("054C", "0EC0", "sony-pulse-passive"),
            ("0B05", "1C0C", "asus-rog-mouse"),
            ("0B05", "1B67", "asus-rog-mouse"),
            ("20BC", "5146", "beitong-kp40a"),
            ("1915", "AE8A", "ninjutso-sora-v2"),
            ("248A", "FA02", "niceboy-zircon"),
            ("25A7", "FA0A", "areson-25a7"),
            ("1D57", "FA55", "delux-inphic-passive"),
            ("379A", "3907", "compx-report8"),
            ("373B", "11DC", "atk-vxe-nordic54"),
            ("373B", "11FE", "compx-report8"),
            ("373B", "112D", "atk-holtek"),
            ("1915", "073A", "waizowl-ogm"),
            ("276D", "1101", "raigor-mouse"),
            ("248A", "FF41", "darmoshark-telink"),
            ("258A", "002E", "sinowealth-258a-002f"),
            ("320F", "50C3", "evision-keyboard"),
            ("3738", "00BD", "evision-keyboard"),
            ("369B", "0024", "thunderobot-ml903"),
            ("0D8C", "0343", "mchose-v9-headset"),
            ("35BB", "A008", "hecate-g5-max"),
            ("25AA", "2010", "taidu-tsg809"),
            ("10D6", "0016", "atk-n9v2-ultimate"),
            ("373B", "133F", "atk-vxe-nordic54"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(expected),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn plan12f_more_ids_and_new_profiles_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "evision-mouse",
            "asus-rog-keyboard",
            "glorious-model-i2-passive",
            "aula-hero68-xs",
        ] {
            assert!(table.contains_key(id), "缺少新协议 {id}");
        }
        assert_eq!(
            table["evision-mouse"].request.payload,
            vec![0x04, 0xE5, 0xFF, 0x1A, 0x02]
        );
        assert_eq!(table["aula-hero68-xs"].request.payload.len(), 64);
        assert_eq!(table["aula-hero68-xs"].request.payload[63], 0x6E);
        assert_eq!(
            table["glorious-model-i2-passive"].request.transport,
            Transport::Passive
        );
        assert_eq!(table["asus-rog-keyboard"].response.level.offset, 6);
        assert_eq!(
            table["asus-rog-keyboard"].response.charging.when_charging,
            Some(1)
        );
        for (vid, pid, expected) in [
            ("14A5", "C018", "compx-report8"),
            ("260D", "1026", "compx-report8"),
            ("260D", "2013", "compx-report8"),
            ("292B", "F112", "compx-report8"),
            ("3299", "0074", "compx-report8"),
            ("3299", "5406", "compx-report8"),
            ("3554", "FD01", "compx-report8"),
            ("3554", "FD13", "compx-report8"),
            ("373B", "1017", "compx-report8"),
            ("373B", "104B", "compx-report8"),
            ("373B", "1115", "compx-report8"),
            ("373B", "129D", "compx-report8"),
            ("373B", "12CC", "compx-report8"),
            ("33E4", "2619", "compx-report8"),
            ("33E4", "5618", "compx-report8"),
            ("3554", "F511", "compx-report8"),
            ("3554", "F515", "compx-report8"),
            ("3554", "F5A9", "compx-report8"),
            ("3554", "FB5A", "compx-report8"),
            ("3554", "FB63", "compx-report8"),
            ("3554", "F59A", "compx-report8"),
            ("372E", "101C", "eweadn-s9pro"),
            ("372E", "103F", "eweadn-s9pro"),
            ("372E", "10C5", "eweadn-s9pro"),
            ("374A", "A302", "eweadn-s9pro"),
            ("374A", "A316", "eweadn-s9pro"),
            ("331A", "503F", "eweadn-s9pro"),
            ("38EE", "0024", "hecate-g3m"),
            ("258A", "0148", "bytech-20b-keyboard"),
            ("258A", "01E4", "bytech-20b-keyboard"),
            ("3434", "D024", "keychron-link-km"),
            ("3434", "D027", "keychron-link-km"),
            ("3434", "D049", "keychron-link-km"),
            ("3434", "D05B", "keychron-link-km"),
            ("24AE", "1412", "raptoo-vt-passive"),
            ("24AE", "1459", "raptoo-vt-passive"),
            ("24AE", "1B06", "raptoo-vt-passive"),
            ("24AE", "46A9", "raptoo-vt-passive"),
            ("1D57", "211B", "delux-inphic-passive"),
            ("1532", "0095", "razer-90b-feature"),
            ("1532", "0567", "razer-kraken-v4"),
            ("1532", "0A49", "razer-headset-64b"),
            ("0951", "1743", "hyperx-cloud-alpha-wireless"),
            ("0951", "1765", "hyperx-cloud-alpha-wireless"),
            ("03F0", "0D93", "hyperx-cloud2-wireless"),
            ("0B05", "1A24", "asus-rog-mouse"),
            ("0B05", "1CD3", "asus-rog-mouse"),
            ("0B05", "1CD5", "asus-rog-mouse"),
            ("0B05", "1E6B", "asus-rog-pelta"),
            ("093A", "EA01", "ninjutso-ten-sora3"),
            ("3710", "3404", "pulsar-fusion2"),
            ("1915", "072D", "waizowl-ogm"),
            ("258A", "2027", "glorious-model-wireless"),
            ("33E4", "00AA", "g-wolves-old"),
            ("33E4", "001A", "g-wolves-old"),
            ("36A7", "A857", "feature-0x83-generic"),
            ("36A7", "A871", "feature-0x83-generic"),
            ("36A7", "A883", "feature-0x83-generic"),
            ("12D1", "10D1", "evision-mouse"),
            ("320F", "22B6", "evision-mouse"),
            ("3662", "0002", "evision-mouse"),
            ("0B05", "1A83", "asus-rog-keyboard"),
            ("0B05", "1C10", "asus-rog-keyboard"),
            ("093A", "821D", "glorious-model-i2-passive"),
            ("093A", "824D", "glorious-model-i2-passive"),
            ("372E", "103E", "aula-hero68-xs"),
            ("1B1C", "0A51", "corsair-void-legacy"),
            ("1B1C", "0A3F", "corsair-bragi"),
            ("1B1C", "0A41", "corsair-bragi"),
            ("3738", "00F0", "audeze-maxwell"),
            ("A8A4", "2255", "yjx-mouse-f0"),
            ("248A", "5C2E", "ajazz-5c2f"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(expected),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn epos_capricorn_profile_covers_all_epos_capricorn_products() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = table
            .get("epos-capricorn")
            .expect("缺少 epos-capricorn 协议");
        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.vendor, "EPOS");
        assert!(profile.notes.contains("来源"));
        assert!(profile.notes.contains("未实机验证"));
        assert!(profile.match_rule.ignore_usage_page);
        assert_eq!(profile.match_rule.usage, Some(0x0001));
        assert_eq!(profile.request.transport, Transport::WriteRead);
        assert_eq!(profile.request.out_len, Some(107));
        assert!(profile.request.read_matching);
        assert_eq!(profile.response.level.encoding, LevelEncoding::U16Le);
        assert_eq!(profile.response.level.offset, 17);
        for pid in ["0303", "0101", "0089", "0300", "008A", "0301", "009E", "0102"] {
            assert_eq!(
                for_ids("1395", pid, "", &table).map(|item| item.id.as_str()),
                Some("epos-capricorn"),
                "1395:{pid}"
            );
            assert!(
                profile
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1395" && (known.pid == pid || known.wired_pid == pid)),
                "epos-capricorn 应认领 1395:{pid}"
            );
        }
        // GSP 370 走 USB CDC 串口，固件升级 PID 也不得被 HID Capricorn 认领。
        for pid in ["009A", "00AB", "8089", "808A", "8300", "8303"] {
            assert!(
                profile
                    .known_ids
                    .iter()
                    .all(|known| known.pid != pid && known.wired_pid != pid),
                "epos-capricorn 不应认领 1395:{pid}"
            );
        }
        // 旧 Feature 协议保留作兼容回退，新发现由模型指向 epos-capricorn。
        assert!(table.contains_key("epos-h3pro"));
    }

    #[test]
    fn plan12g_remaining_batch_profiles_and_ids_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "mchose-inverted-ff01",
            "jabra-gnp-headset",
            "rongyuan-mouse",
            "motospeed-realtek",
        ] {
            assert!(table.contains_key(id), "缺少新协议 {id}");
        }
        assert_eq!(
            table["jabra-gnp-headset"].request.payload,
            vec![0x05, 0x08, 0x00, 0x20, 0x46, 0x12, 0x02]
        );
        assert!(
            table["jabra-gnp-headset"]
                .known_ids
                .iter()
                .any(|known| known.vid == "0B0E" && known.pid == "2519")
        );
        assert_eq!(
            table["mchose-inverted-ff01"].response.transform,
            ByteTransform::Invert
        );
        assert_eq!(table["mchose-inverted-ff01"].response.level.offset, 11);
        assert!(table["motospeed-realtek"].match_rule.ignore_usage_page);
        assert_eq!(table["motospeed-realtek"].match_rule.interface, Some(4));
        assert_eq!(table["motospeed-realtek"].response.level.mask, Some(127));
        assert_eq!(table["motospeed-realtek"].response.charging.mask, Some(128));
        assert_eq!(table["rongyuan-mouse"].match_rule.feature_len, Some(65));
        for (vid, pid, expected) in [
            ("484D", "1002", "pulsar-fusion2"),
            ("373B", "124C", "atk-vxe-nordic54"),
            ("374A", "A281", "rongyuan-keyboard"),
            ("3537", "1022", "gamesir-report12-f2"),
            ("3537", "6700", "gamesir-report12-f2"),
            ("3837", "4028", "mchose-a7-v3"),
            ("3837", "4031", "mchose-a7-v3"),
            ("3837", "4010", "mchose-inverted-ff01"),
            ("3837", "4011", "mchose-inverted-ff01"),
            ("3837", "4021", "mchose-inverted-ff01"),
            ("41E4", "1102", "mchose-inverted-ff01"),
            ("0B0E", "2517", "jabra-gnp-headset"),
            ("0B0E", "2519", "jabra-gnp-headset"),
            ("0B0E", "2546", "jabra-gnp-headset"),
            ("0B0E", "2548", "jabra-gnp-headset"),
            ("374A", "A334", "rongyuan-mouse"),
            ("0BDA", "FFE6", "motospeed-realtek"),
            ("0BDA", "FFE7", "motospeed-realtek"),
            ("0BDA", "FFF2", "motospeed-realtek"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|profile| profile.id.as_str()),
                Some(expected),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn sony_pulse_explore_and_inzone_buds_profiles_resolve() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let pulse = table
            .get("sony-pulse-explore")
            .expect("缺少 sony-pulse-explore 协议");
        assert_eq!(pulse.schema_version, 1);
        assert_eq!(pulse.vendor, "索尼 Sony");
        assert!(pulse.notes.contains("来源"));
        assert!(pulse.notes.contains("未实机验证"));
        assert!(pulse.match_rule.ignore_usage_page);
        assert_eq!(pulse.match_rule.usage, None);
        assert_eq!(pulse.match_rule.feature_len, Some(64));
        assert_eq!(pulse.request.transport, Transport::FeatureRead);
        assert_eq!(pulse.request.report_id, Some(0xB0));
        assert_eq!(pulse.request.in_len, Some(64));
        assert!(pulse.request.read_matching);
        for (vid, pid) in [("054C", "0ECC"), ("054C", "0ED0")] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|item| item.id.as_str()),
                Some("sony-pulse-explore"),
                "{vid}:{pid}"
            );
            assert!(
                pulse
                    .known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid == pid),
                "sony-pulse-explore 应认领 {vid}:{pid}"
            );
        }
        let buds = table
            .get("sony-inzone-buds")
            .expect("缺少 sony-inzone-buds 协议");
        assert_eq!(buds.schema_version, 1);
        assert_eq!(buds.vendor, "索尼 Sony");
        assert!(buds.notes.contains("来源"));
        assert!(buds.notes.contains("未实机验证"));
        assert_eq!(buds.match_rule.usage_page, 0xFF04);
        assert_eq!(buds.match_rule.usage, Some(0x0001));
        assert_eq!(buds.request.transport, Transport::WriteRead);
        assert_eq!(
            buds.request.payload,
            vec![
                0x02, 0x0C, 0x01, 0x00, 0xFC, 0x08, 0x96, 0xC3, 0x41, 0x04, 0x01, 0x02, 0x00, 0xA1
            ]
        );
        assert_eq!(buds.request.out_len, Some(64));
        assert_eq!(buds.request.in_len, Some(64));
        assert!(buds.request.read_matching);
        assert_eq!(
            for_ids("054C", "0EC2", "", &table).map(|item| item.id.as_str()),
            Some("sony-inzone-buds")
        );
        assert!(
            buds.known_ids
                .iter()
                .any(|known| known.vid == "054C" && known.pid == "0EC2")
        );
    }

    #[test]
    fn logitech_centurion_profile_claims_new_ids_and_keeps_legacy_profiles() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = table
            .get("logitech-centurion")
            .expect("缺少 logitech-centurion 协议");
        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.vendor, "罗技 Logitech");
        assert!(profile.notes.contains("来源"));
        assert!(profile.notes.contains("未实机验证"));
        assert_eq!(profile.match_rule.usage_page, 0xFFA0);
        assert_eq!(profile.match_rule.usage, Some(0x0001));
        assert_eq!(profile.match_rule.interface, None, "接口号按型号在 profile_interface_ok 门控");
        assert_eq!(profile.request.transport, Transport::WriteRead);
        assert_eq!(
            profile.request.payload,
            vec![0x50, 0x23, 0x05, 0x00, 0x00, 0x01, 0x00, 0x03]
        );
        assert_eq!(profile.request.out_len, Some(64));
        assert_eq!(profile.request.in_len, Some(64));
        assert!(profile.request.read_matching);
        for pid in ["0B18", "0B45", "0B35", "0B2E"] {
            assert_eq!(
                for_ids("046D", pid, "", &table).map(|item| item.id.as_str()),
                Some("logitech-centurion"),
                "046D:{pid}"
            );
        }
        for (pid, wired) in [("0B18", ""), ("0B45", ""), ("0B35", "0B2E")] {
            assert!(
                profile
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "046D" && known.pid == pid && known.wired_pid == wired),
                "logitech-centurion 应认领 046D:{pid} (wired {wired})"
            );
        }
        // G325 只保留 0B21，旧 PRO X 2 0AF7 不受影响。
        let g325 = &table["logitech-g325"];
        assert!(
            g325.known_ids
                .iter()
                .all(|known| known.pid != "0B18" && known.wired_pid != "0B18")
        );
        assert_eq!(
            &g325.request.payload[..11],
            &[0x50, 0x23, 0x0B, 0x00, 0x03, 0x1A, 0x00, 0x03, 0x00, 0x07, 0x0A]
        );
        assert_eq!(
            for_ids("046D", "0B21", "", &table).map(|item| item.id.as_str()),
            Some("logitech-g325")
        );
        let pro_x2 = &table["logitech-pro-x2-lightspeed"];
        assert_eq!(
            pro_x2.request.payload,
            vec![0x51, 0x08, 0x00, 0x03, 0x1A, 0x00, 0x03, 0x00, 0x04, 0x0A]
        );
        assert_eq!(
            for_ids("046D", "0AF7", "", &table).map(|item| item.id.as_str()),
            Some("logitech-pro-x2-lightspeed")
        );
    }

    #[test]
    fn ajazz_ahub_profile_and_alienware_rename_hold() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // AJAZZ AHUB：60 个 PID，ED00 从雷神迁入；ED20 键盘不收录。
        let ahub = &table["ajazz-ahub"];
        assert_eq!(ahub.vendor, "黑爵 AJAZZ");
        assert_eq!(ahub.known_ids.len(), 60);
        assert!(ahub.notes.contains("来源") && ahub.notes.contains("未实机验证"));
        assert_eq!(ahub.match_rule.usage_page, 0xFFA0);
        assert_eq!(ahub.match_rule.usage, Some(0x0002));
        assert_eq!(ahub.request.transport, Transport::WriteRead);
        assert_eq!(ahub.request.payload, vec![0x0B, 0x13]);
        assert_eq!(ahub.request.out_len, Some(64));
        assert!(ahub.request.read_matching);
        assert_eq!(ahub.response.level.offset, 18);
        assert_eq!(ahub.response.charging.offset, Some(17));
        assert_eq!(ahub.response.charging.when_charging, Some(1));
        for known in &ahub.known_ids {
            assert_eq!(known.vid, "363C");
            assert_eq!(
                for_ids(&known.vid, &known.pid, "", &table).map(|item| item.id.as_str()),
                Some("ajazz-ahub"),
                "363C:{}",
                known.pid
            );
        }
        assert!(ahub.known_ids.iter().all(|known| known.pid != "ED20"));
        assert!(for_ids("363C", "ED20", "", &table).is_none());
        // 雷神 363C NearLink 保留在 thunderobot-ml903。
        let thunderobot = &table["thunderobot-ml903"];
        assert!(
            thunderobot
                .known_ids
                .iter()
                .all(|known| !(known.vid == "363C" && known.pid == "ED00"))
        );
        for pid in ["FF93", "FF99", "FF9B", "FF9D", "FF9F"] {
            assert_eq!(
                for_ids("363C", pid, "", &table).map(|item| item.id.as_str()),
                Some("thunderobot-ml903"),
                "363C:{pid}"
            );
        }

        // Alienware 413C:211D 改为 Alienware Pro Wireless 键盘身份，旧 AW920H 映射移除。
        assert!(!table.contains_key("alienware-aw920h"));
        let alienware = &table["alienware-pro-wireless"];
        assert_eq!(alienware.label, "外星人 Alienware Pro Wireless 键盘");
        assert_eq!(alienware.vendor, "外星人 Alienware");
        assert_eq!(alienware.match_rule.interface, Some(1));
        assert_eq!(alienware.match_rule.feature_len, Some(65));
        assert_eq!(alienware.response.level.min, 1);
        assert_eq!(
            for_ids("413C", "211D", "", &table).map(|item| item.id.as_str()),
            Some("alienware-pro-wireless")
        );

        // 小批量补 ID 归属核对。
        for (vid, pid, profile) in [
            ("373B", "1261", "atk-n9v2-ultimate"),
            ("373B", "12D3", "atk-n9v2-ultimate"),
            ("373B", "12D5", "atk-n9v2-ultimate"),
            ("0951", "1727", "hyperx-pulsefire-wireless"),
            ("03F0", "0F8F", "hyperx-pulsefire-wireless"),
            ("0951", "16E2", "hyperx-pulsefire-wireless"),
            ("36F9", "AA22", "x7-crociris"),
            ("3554", "1111", "x7-crociris"),
            ("3554", "1112", "x7-crociris"),
            ("36B0", "3091", "rainy75-v2"),
            ("36B0", "3098", "rainy75-v2"),
        ] {
            assert_eq!(
                for_ids(vid, pid, "", &table).map(|item| item.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn rainy75_keyboard_matches_ferloom_slow_profile_and_skn_qmk_via_moves_ids() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let rainy = &table["rainy75-keyboard"];
        assert_eq!(
            rainy.request.payload,
            vec![0x04, 0x20, 0x00, 0x1A, 0x06]
        );
        assert_eq!(rainy.request.out_len, Some(64));
        assert_eq!(rainy.request.in_len, Some(64));
        assert!(rainy.request.read_matching);
        assert_eq!(rainy.response.min_length, 10);
        assert_eq!(
            rainy.response.markers,
            vec![(0, 4), (1, 32), (2, 0), (3, 26), (5, 0), (6, 0)]
        );
        assert_eq!(rainy.response.level.offset, 8);
        assert_eq!(
            (rainy.response.level.min, rainy.response.level.max),
            (1, 100)
        );
        assert_eq!(rainy.response.charging.offset, Some(9));
        assert!(rainy.response.charging.nonzero);
        for needle in [
            "ferloom",
            "#1056",
            "#1061",
            "#1034",
            "#1272",
            "未实机验证",
        ] {
            assert!(rainy.notes.contains(needle), "notes 缺少 {needle}");
        }

        let skn = &table["skn-qmk-via"];
        assert_eq!(skn.request.payload, vec![0x00, 0xA4]);
        assert_eq!(skn.request.out_len, Some(33));
        assert_eq!(skn.request.in_len, Some(33));
        assert_eq!(skn.match_rule.usage_page, 0xFF60);
        assert_eq!(skn.match_rule.usage, Some(0x0061));
        for pid in ["1310", "1313", "1316", "1329", "132B", "150C"] {
            assert_eq!(
                for_ids("362D", pid, "", &table).map(|p| p.id.as_str()),
                Some("skn-qmk-via"),
                "362D:{pid}"
            );
            assert!(
                !table["sonix-keyboard"]
                    .known_ids
                    .iter()
                    .any(|k| k.vid == "362D" && k.pid == pid),
                "sonix-keyboard 不应再含 362D:{pid}"
            );
        }
        assert!(
            !table["sonix-keyboard"]
                .known_ids
                .iter()
                .any(|k| k.vid == "362D" && k.pid == "D101"),
            "362D:D101 证据不足，先从 sonix-keyboard 摘除"
        );
        assert!(for_ids("362D", "D101", "", &table).is_none());
    }

    #[test]
    fn rainy75_v2_passive_listener_profile_is_read_only_and_matches_ferloom() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["rainy75-v2"];
        assert_eq!(profile.request.transport, Transport::Passive);
        assert_eq!(profile.request.in_len, Some(257));
        assert!(profile.request.payload.is_empty());
        assert!(profile.request.steps.is_none());
        assert_eq!(profile.match_rule.usage_page, 0xFF60);
        assert_eq!(profile.match_rule.usage, Some(0x0061));
        let passive = profile.passive.as_ref().expect("rainy75-v2 被动 7s 窗口");
        assert_eq!(passive.initial_wait_ms, 7000);
        assert_eq!(passive.stale_after_s, 15.0);
        assert_eq!(profile.response.level.offset, 3);
        assert_eq!((profile.response.level.min, profile.response.level.max), (1, 100));
        assert_eq!(profile.response.charging.offset, Some(4));
        assert_eq!(profile.response.charging.when_charging, Some(2));
        for pid in ["3071", "3075", "3091", "3098"] {
            assert_eq!(
                for_ids("36B0", pid, "", &table).map(|item| item.id.as_str()),
                Some("rainy75-v2"),
                "36B0:{pid}"
            );
        }
    }

    #[test]
    fn mchose_0x4d_profiles_use_correct_frame_and_shared_4042_stays_split() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in ["mchose-a7-v3", "mchose-v2-protocol"] {
            let profile = &table[id];
            assert_eq!(
                profile.request.payload,
                vec![0x4D, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x08],
                "{id} 请求帧"
            );
            assert_eq!(profile.request.out_len, Some(64), "{id}");
            assert_eq!(profile.request.in_len, Some(64), "{id}");
            assert!(profile.request.read_matching, "{id}");
            assert_eq!(profile.match_rule.usage_page, 0xFF01, "{id}");
            assert_eq!(profile.match_rule.usage, Some(0x0001), "{id}");
            assert_eq!(profile.response.min_length, 21, "{id}");
            assert_eq!(
                profile.response.markers,
                vec![(0, 0x4D), (4, 0), (5, 9)],
                "{id}"
            );
            assert_eq!(profile.response.level.offset, 20, "{id}");
            assert_eq!(
                (profile.response.level.min, profile.response.level.max),
                (1, 100),
                "{id}"
            );
            assert_eq!(profile.response.charging.offset, Some(19), "{id}");
            assert!(profile.response.charging.nonzero, "{id}");
            assert!(profile.notes.contains("未实机验证"), "{id}");
        }
        let legacy = &table["mchose-v2-protocol"];
        assert!(
            legacy.known_ids.is_empty(),
            "旧版兼容 profile 不得再抢占 100B/1014 等 PID"
        );

        let a7 = &table["mchose-a7-v3"];
        for pid in ["4035", "4042", "4026", "4034", "403B", "4027", "403C"] {
            assert!(
                a7.known_ids
                    .iter()
                    .any(|known| known.vid == "3837" && known.pid == pid),
                "mchose-a7-v3 缺少 3837:{pid}"
            );
        }
        assert_eq!(
            for_ids("3837", "1014", "", &table).map(|profile| profile.id.as_str()),
            Some("mchose-a7-v3")
        );
        let owners = exact_matches("3837", "4042", "", &table);
        assert!(owners.iter().any(|profile| profile.id == "mchose-a7-v3"));
        assert!(owners.iter().any(|profile| profile.id == "mchose-gmouse"));
    }

    #[test]
    fn myfinder_43ea590_profiles_resolve_without_breaking_shared_pids() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in [
            "rongyuan-keyboard",
            "langtu-t87-2g4",
            "rapoo-vpr8-dock-passive",
            "scyrox-8k-eweadn-8k",
        ] {
            let profile = table.get(id).unwrap_or_else(|| panic!("缺少协议 {id}"));
            assert!(
                profile.notes.contains("myfinder 43ea590"),
                "{id} 缺来源"
            );
            assert!(
                profile.notes.contains("未实机验证") || profile.notes.contains("待实机验证"),
                "{id} 缺未实机验证标注"
            );
        }
        assert_eq!(
            for_ids("374A", "A272", "", &table).map(|profile| profile.id.as_str()),
            Some("rongyuan-keyboard")
        );
        let rongyuan = &table["rongyuan-keyboard"];
        assert!(rongyuan.known_ids.iter().any(|known| {
            known.vid == "374A" && known.pid == "A272"
        }));
        assert_eq!(rongyuan.response.markers, vec![(0, 0), (4, 0)]);
        assert_eq!(
            rongyuan.response.any_markers,
            vec![vec![(7, 1)], vec![(7, 3)]]
        );
        assert_eq!(
            for_ids("0C45", "FEFE", "", &table).map(|profile| profile.id.as_str()),
            Some("eweadn-x87")
        );
        let langtu = &table["langtu-t87-2g4"];
        assert_eq!(langtu.match_rule.interface, Some(3));
        assert_eq!(langtu.request.payload, vec![0x00, 0xAA, 0x10, 0x18, 0x00]);
        assert_eq!((langtu.request.out_len, langtu.request.in_len), (Some(33), Some(33)));
        assert_eq!(langtu.response.level.offset, 25);
        assert_eq!((langtu.response.level.min, langtu.response.level.max), (1, 100));
        assert_eq!(
            for_ids("24AE", "145A", "", &table).map(|profile| profile.id.as_str()),
            Some("rapoo-vpr8-dock-passive")
        );
        assert_eq!(
            for_ids("24AE", "1411", "", &table).map(|profile| profile.id.as_str()),
            Some("raptoo-vt-passive")
        );
        assert_eq!(
            for_ids("3554", "F517", "", &table).map(|profile| profile.id.as_str()),
            Some("scyrox-8k")
        );
        assert!(table["scyrox-8k"]
            .known_ids
            .iter()
            .any(|known| known.vid == "3554" && known.pid == "F517"));
        assert!(table["scyrox-8k-eweadn-8k"]
            .known_ids
            .iter()
            .any(|known| known.vid == "3554" && known.pid == "F517"));
        let eweadn = &table["scyrox-8k-eweadn-8k"];
        assert_eq!(eweadn.response.exact_length, Some(17));
        assert_eq!((eweadn.request.out_len, eweadn.request.in_len), (Some(17), Some(17)));
        let delux = &table["delux-inphic-passive"];
        assert_eq!(delux.response.status.ok_values, vec![1, 2, 3]);
        assert!(delux.response.markers.contains(&(0, 3)));
        assert_eq!(
            delux.response.any_markers,
            vec![vec![(2, 0x40)], vec![(2, 0x41)]]
        );
    }

    #[test]
    fn brimdeck_and_other_20261228_profiles_fields() {
        let (table, errors) = load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        for (vid, pid, profile) in [
            ("0B05", "1E32", "asus-rog-speednova"),
            ("3434", "D060", "keychron-link-km"),
            ("391D", "1023", "vgn-f1-kc2"),
            ("391D", "1024", "vgn-f1-kc2"),
            ("391D", "1025", "vgn-f1-kc2"),
            ("391D", "103C", "vgn-f1-kc2"),
            ("391D", "103D", "vgn-f1-kc2"),
            ("391D", "1042", "vgn-f1-kc2"),
            ("391D", "1043", "vgn-f1-kc2"),
            ("391D", "1045", "vgn-f1-kc2"),
            ("362D", "FF09", "skn-qinglong"),
            ("36F9", "F039", "xiberia-t7"),
            ("36F9", "C009", "xiberia-t7"),
            ("36F9", "F009", "xiberia-t7"),
            ("36F9", "F027", "xiberia-t7"),
            ("10D6", "4801", "xiberia-t7"),
            ("260D", "1135", "compx-report8"),
            ("260D", "1163", "compx-report8"),
            ("260D", "1238", "compx-report8"),
            ("260D", "1246", "compx-report8"),
            ("260D", "1258", "compx-report8"),
            ("260D", "1333", "compx-report8"),
            ("1915", "AE13", "ninjutso-sora-v2"),
            ("1915", "AE15", "ninjutso-sora-v2"),
            ("1038", "183A", "steelseries-aerox-wireless"),
            ("260D", "1117", "dareu-a950-air"),
            ("3837", "2025", "mchose-qhw-wired"),
            ("3837", "2023", "mchose-qhw-wired"),
            ("320F", "22BA", "aula-v9pro-plus"),
            ("05AC", "024F", "sonix-f99-max"),
            ("0C45", "FEFE", "sonix-f87-prov2d"),
            ("3151", "5026", "rongyuan-5026"),
            ("3151", "4007", "rongyuan-ext"),
            ("342D", "E3E0", "rongyuan-ext"),
            ("39AB", "9019", "rongyuan-ext"),
        ] {
            assert!(
                table[profile]
                    .known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid == pid),
                "{profile} 缺 {vid}:{pid}"
            );
        }
        assert_eq!(
            for_ids("0C45", "FEFE", "", &table).map(|profile| profile.id.as_str()),
            Some("eweadn-x87"),
            "新增 AULA AA1018 协议不能顶掉 0C45:FEFE 的既有回退协议"
        );

        let mchose = &table["mchose-qhw-wired"];
        assert_eq!(mchose.known_ids.len(), 2);
        assert_eq!(mchose.match_rule.usage_page, 0xFF80);
        assert_eq!(mchose.match_rule.usage, Some(0x0001));
        assert_eq!(mchose.request.transport, Transport::WriteRead);
        assert_eq!(
            mchose.request.payload,
            vec![0x4D, 0x01, 0x03, 0x00, 0x04, 0x09, 0x00, 0x01, 0x0F]
        );
        assert_eq!(
            (mchose.request.out_len, mchose.request.in_len),
            (Some(64), Some(64))
        );
        assert!(mchose.request.read_matching);
        assert_eq!(mchose.response.min_length, 10);
        assert_eq!(mchose.response.level.offset, 9);
        assert_eq!(mchose.response.charging.offset, Some(8));
        assert_eq!(mchose.response.charging.when_charging_any, vec![1, 2]);

        let v9 = &table["aula-v9pro-plus"];
        assert_eq!(v9.known_ids.len(), 1);
        assert_eq!(v9.match_rule.usage_page, 0xFF1C);
        assert_eq!(v9.match_rule.usage, Some(0x0092));
        assert_eq!(v9.request.payload, vec![0x04, 0x00, 0x00, 0x1A, 0x00]);
        assert_eq!(
            (v9.request.out_len, v9.request.in_len),
            (Some(64), Some(64))
        );
        assert_eq!(
            (v9.response.level.min, v9.response.level.max),
            (1, 100)
        );
        assert_eq!(v9.response.charging.offset, Some(9));
        assert!(v9.response.charging.nonzero);

        let f99 = &table["sonix-f99-max"];
        assert_eq!(f99.match_rule.interface, Some(3));
        assert_eq!(
            f99.request.payload,
            vec![0x00, 0xAA, 0x10, 0x18, 0x00]
        );
        assert_eq!(
            (f99.request.out_len, f99.request.in_len),
            (Some(33), Some(33))
        );
        assert_eq!(f99.response.min_length, 27);
        assert!(f99.response.markers.contains(&(0, 0x55)));
        assert!(f99.response.markers.contains(&(3, 0x00)));
        assert_eq!(f99.response.charging.offset, Some(26));
        assert_eq!(f99.response.charging.when_charging_any, vec![1, 2]);
        let f87 = &table["sonix-f87-prov2d"];
        assert_eq!(f87.match_rule.interface, Some(3));
        assert_eq!(f87.response.min_length, 27);
        assert_eq!(f87.response.charging.offset, None);
        assert!(f87.response.charging.when_charging_any.is_empty());

        let r5026 = &table["rongyuan-5026"];
        assert_eq!(r5026.match_rule.usage_page, 0xFFFF);
        assert_eq!(r5026.match_rule.usage, Some(0x0002));
        assert_eq!(r5026.match_rule.interface, Some(2));
        assert_eq!(r5026.match_rule.feature_len, Some(65));
        assert_eq!(r5026.request.transport, Transport::FeatureRead);
        assert!(r5026.request.payload.is_empty());
        assert_eq!(r5026.request.in_len, Some(65));
        assert_eq!(r5026.request.report_id, Some(0));
        assert_eq!(r5026.response.min_length, 4);

        let ext = &table["rongyuan-ext"];
        assert_eq!(ext.known_ids.len(), 68);
        assert_eq!(ext.match_rule.feature_len, Some(65));
        assert_eq!(ext.request.transport, Transport::FeatureWriteRead);
        assert_eq!(ext.request.payload.len(), 65);
        assert_eq!(&ext.request.payload[..2], &[0x00, 0xF7]);
        assert_eq!(
            (ext.request.out_len, ext.request.in_len),
            (Some(65), Some(65))
        );
        assert_eq!(ext.request.report_id, Some(0));
        assert_eq!(ext.response.min_length, 10);
        assert_eq!(ext.response.markers, vec![(0, 0x00)]);
        assert_eq!(ext.response.charging.offset, None);
        assert!(ext.response.charging.when_charging_any.is_empty());
    }
}
