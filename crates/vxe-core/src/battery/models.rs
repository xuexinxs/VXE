//! 设备型号目录：描述“这是哪台设备”，与“怎么读”的协议库分开。
//!
//! 每个型号一条独立信息（名称、厂商、图标、VID/PID、型号码、默认协议、
//! 产品名匹配串）。多个型号可以共用同一份读取协议；VID:PID 被共用时，
//! 扫描会返回多个候选，由添加窗让用户选择。
//!
//! 没有显式条目的协议会自动生成一条同 id 的型号（名称取协议名），
//! 保证旧协议始终有可展示的设备身份；常用共用型号在 `MODELS_JSON` 里拆开。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::profiles::{KnownId, Profile};

/// 一个可选择的设备型号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default)]
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub link: String,
    /// 默认读取协议（profile id）。
    pub profile: String,
    #[serde(default)]
    pub known_ids: Vec<KnownId>,
    #[serde(default)]
    pub model_code: Option<u16>,
    /// HID 产品串匹配片段（不区分大小写）；空 = 不参与产品名匹配。
    #[serde(default)]
    pub products: Vec<String>,
    #[serde(default)]
    pub keywords: String,
}

/// 添加窗下拉用的轻量选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    pub vendor: String,
    pub keywords: String,
    pub profile: String,
    pub icon: String,
    pub link: String,
}

/// 一次型号识别的结果。`selected` 为空且候选非空 = 需要用户选择。
#[derive(Debug, Clone)]
pub struct ModelPick<'a> {
    pub candidates: Vec<&'a Model>,
    pub selected: Option<&'a Model>,
}

impl ModelPick<'_> {
    #[must_use]
    pub fn ambiguous(&self) -> bool {
        self.selected.is_none() && self.candidates.len() > 1
    }
}

pub fn choice(model: &Model) -> ModelChoice {
    ModelChoice {
        id: model.id.clone(),
        label: model.label.clone(),
        vendor: model.vendor.clone(),
        keywords: model.keywords.clone(),
        profile: model.profile.clone(),
        icon: model.icon.clone(),
        link: model.link.clone(),
    }
}

/// 显式拆分的型号。未列出的协议自动生成同 id 型号。
const MODELS_JSON: &str = r#"{
  "rainy75-keyboard": {
    "label": "WOB Rainy 75 键盘",
    "vendor": "WOB",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rainy75-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": ""
      }
    ],
    "products": [
      "RAINY 75",
      "RAINY75"
    ],
    "keywords": "Rainy 75 WOB"
  },
  "vxe-r1": {
    "label": "威界 VXE R1 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": "10C7"
      }
    ],
    "products": [
      "R1"
    ],
    "keywords": "R1 Nearlink 星闪 蜻蜓 VXE"
  },
  "vxe-v3-nk-mouse": {
    "label": "威界 VXE V3 NK 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": "10C7"
      }
    ],
    "products": [
      "V3"
    ],
    "keywords": "V3 NK 蜻蜓 Dragonfly VXE"
  },
  "mchose-g75-pro": {
    "label": "迈从 G75 Pro 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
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
      }
    ],
    "products": [
      "G75 PRO"
    ],
    "keywords": "G75 Pro 迈从"
  },
  "mchose-z75s": {
    "label": "迈从 Z75S 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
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
      }
    ],
    "products": [
      "Z75S"
    ],
    "keywords": "Z75S 迈从"
  },
  "mchose-k99": {
    "label": "迈从 K99 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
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
      }
    ],
    "products": [
      "K99"
    ],
    "keywords": "K99 迈从"
  },
  "mchose-gx87": {
    "label": "迈从 GX87 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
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
      }
    ],
    "products": [
      "GX87"
    ],
    "keywords": "GX87 迈从"
  },
  "mchose-g75": {
    "label": "迈从 G75 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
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
      }
    ],
    "products": [
      "G75"
    ],
    "keywords": "G75 迈从"
  },
  "leobog-hi75c-pro": {
    "label": "莱奥伯格 LEOBOG Hi75c Pro 键盘",
    "vendor": "莱奥伯格 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "leobog-hi75c",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [
      "HI75C"
    ],
    "keywords": "Hi75c Pro LEOBOG"
  },
  "leobog-hi98-pro": {
    "label": "莱奥伯格 LEOBOG HI98PRO 键盘",
    "vendor": "莱奥伯格 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "leobog-hi75c",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [
      "HI98"
    ],
    "keywords": "HI98PRO LEOBOG"
  },
  "vxe-r1-pro-max": {
    "label": "威界 VXE R1 Pro Max 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-r1-family",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F58A",
        "wired_pid": "F58C"
      }
    ],
    "products": [
      "R1 PRO MAX"
    ],
    "keywords": "R1 Pro Max VXE"
  },
  "vxe-r1-se-plus": {
    "label": "威界 VXE R1 SE+ 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-r1-family",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F58E",
        "wired_pid": "F58F"
      }
    ],
    "products": [
      "R1 SE"
    ],
    "keywords": "R1 SE+ VXE"
  },
  "vgn-dragonfly3-pro-max": {
    "label": "VGN 蜻蜓 3 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "3 PRO MAX"
    ],
    "keywords": "蜻蜓 3 Pro Max VGN"
  },
  "vgn-y2-v2-pro-max": {
    "label": "VGN Y2 V2 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "Y2 V2"
    ],
    "keywords": "Y2 V2 Pro Max VGN"
  },
  "vgn-f1-v2-pro-max": {
    "label": "VGN F1 V2 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "F1 V2"
    ],
    "keywords": "F1 V2 Pro Max VGN"
  },
  "vgn-dragonfly3-ultra": {
    "label": "VGN 蜻蜓 3 Ultra 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "3 ULTRA"
    ],
    "keywords": "蜻蜓 3 Ultra VGN"
  },
  "vgn-f1-v5-ultra": {
    "label": "VGN F1 V5 Ultra 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "F1 V5"
    ],
    "keywords": "F1 V5 Ultra VGN"
  },
  "vgn-f2-v2-ultra": {
    "label": "VGN F2 V2 Ultra 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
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
      }
    ],
    "products": [
      "F2 V2"
    ],
    "keywords": "F2 V2 Ultra VGN"
  },
  "atk-f1-pro-max": {
    "label": "艾泰克 ATK F1 Pro Max 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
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
      }
    ],
    "products": [
      "F1 PRO MAX"
    ],
    "keywords": "F1 Pro Max ATK"
  },
  "atk-f1-v3": {
    "label": "艾泰克 ATK F1 V3 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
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
      }
    ],
    "products": [
      "F1 V3"
    ],
    "keywords": "F1 V3 ATK"
  },
  "atk-f1-ultimate": {
    "label": "艾泰克 ATK F1 Ultimate 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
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
      }
    ],
    "products": [
      "F1 ULTIMATE"
    ],
    "keywords": "F1 Ultimate ATK"
  },
  "asus-rog-omni-harpe": {
    "label": "华硕 ROG HARPE 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [
      "HARPE"
    ],
    "keywords": "HARPE Omni 华硕 ROG"
  },
  "asus-rog-omni-keris": {
    "label": "华硕 ROG KERIS 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [
      "KERIS"
    ],
    "keywords": "KERIS Omni 华硕 ROG"
  },
  "hyperx-cloud3": {
    "label": "极度未知 HyperX Cloud III Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud3-wireless",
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
      }
    ],
    "products": [
      "CLOUD III"
    ],
    "keywords": "Cloud III HyperX Wireless"
  },
  "hyperx-cloud2-core": {
    "label": "极度未知 HyperX Cloud II Core Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud3-wireless",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0995",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0795",
        "wired_pid": ""
      }
    ],
    "products": [
      "CLOUD II"
    ],
    "keywords": "Cloud II Core HyperX Wireless"
  },
  "pulsar-x2": {
    "label": "派世 Pulsar X2 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-x2",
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
    "products": [
      "X2"
    ],
    "keywords": "X2 Pulsar"
  },
  "pulsar-link-8k": {
    "label": "派世 Pulsar Link 8K 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-x2",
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
    "products": [
      "LINK"
    ],
    "keywords": "Link 8K Pulsar"
  },
  "mchose-a7-v3-pro": {
    "label": "迈从 A7 V3 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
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
      }
    ],
    "products": [
      "A7 V3"
    ],
    "keywords": "A7 V3 Pro 迈从"
  },
  "mchose-a7-v3-ultra": {
    "label": "迈从 A7 V3 Ultra+ 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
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
      }
    ],
    "products": [
      "A7 V3 ULTRA"
    ],
    "keywords": "A7 V3 Ultra+ 迈从"
  },
  "taidu-tsg809": {
    "label": "钛度 TSG809 鼠标",
    "vendor": "钛度 TAIDU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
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
      }
    ],
    "products": [
      "TSG809"
    ],
    "keywords": "TSG809 钛度"
  },
  "hjsdzhi-s1-v2": {
    "label": "钛度 HJSDZHI S1-V2 鼠标",
    "vendor": "钛度 TAIDU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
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
      }
    ],
    "products": [
      "S1-V2"
    ],
    "keywords": "S1-V2 HJSDZHI"
  }
}"#;

/// A/B 扩充型号：补充多型号共用 profile 的具体型号名，避免全部落到协议名。
const COMMUNITY_MODELS_JSON: &str = r#"{
  "atk-a9-ultimate": {
    "label": "艾泰克 ATK A9 Ultimate 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11B6",
        "wired_pid": ""
      }
    ],
    "products": [
      "A9 ULTIMATE"
    ],
    "keywords": "A9 Ultimate 艾泰克 ATK"
  },
  "atk-zero": {
    "label": "艾泰克 ATK Zero 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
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
        "pid": "1216",
        "wired_pid": ""
      }
    ],
    "products": [
      "ZERO"
    ],
    "keywords": "Zero 艾泰克 ATK"
  },
  "vgn-f1-pro-4k": {
    "label": "VGN 蜻蜓 F1 Pro 4K 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F505",
        "wired_pid": ""
      }
    ],
    "products": [
      "F1 PRO"
    ],
    "keywords": "F1 Pro 4K VGN 蜻蜓"
  },
  "vgn-f1-pro-wired": {
    "label": "VGN 蜻蜓 F1 Pro 有线鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "USB",
    "profile": "vgn-f1-pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F502",
        "wired_pid": ""
      }
    ],
    "products": [
      "F1 PRO"
    ],
    "keywords": "F1 Pro 有线 VGN 蜻蜓 有线鼠标"
  },
  "vgn-f2-master": {
    "label": "VGN 蜻蜓 F2 大师+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f2-compx",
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
      }
    ],
    "products": [
      "F2"
    ],
    "keywords": "F2 大师 VGN 蜻蜓"
  },
  "vgn-f2-pro-max": {
    "label": "VGN 蜻蜓 F2 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f2-compx",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB3D",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB3E",
        "wired_pid": ""
      }
    ],
    "products": [
      "F2 PRO MAX"
    ],
    "keywords": "F2 Pro Max VGN 蜻蜓"
  },
  "mchose-g87-v2": {
    "label": "迈从 G87 V2 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-qhw-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "3033",
        "wired_pid": ""
      }
    ],
    "products": [
      "G87"
    ],
    "keywords": "G87 V2 迈从"
  },
  "mchose-kb-41e4": {
    "label": "迈从 41E4 键盘接收器",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb-ff04",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "2001",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "41E4 接收器 迈从 MCHOSE 键盘接收器"
  },
  "mchose-v9-turbo-plus": {
    "label": "迈从 V9 Turbo+ 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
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
      }
    ],
    "products": [
      "V9 TURBO+"
    ],
    "keywords": "V9 Turbo+ 迈从"
  },
  "mchose-v9-turbo": {
    "label": "迈从 V9 Turbo 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "600D",
        "wired_pid": ""
      }
    ],
    "products": [
      "V9 TURBO"
    ],
    "keywords": "V9 Turbo 迈从"
  },
  "mchose-x9": {
    "label": "迈从 X9 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6045",
        "wired_pid": ""
      }
    ],
    "products": [
      "X9"
    ],
    "keywords": "X9 迈从"
  },
  "mchose-v9-pro2": {
    "label": "迈从 V9 Pro 2 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-pro2-headset",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6011",
        "wired_pid": ""
      }
    ],
    "products": [
      "MCHOSE V9 Pro 2"
    ],
    "keywords": "V9 Pro 2 V9PRO2 6011 耳机 MCHOSE"
  },
  "mchose-r9": {
    "label": "迈从 R9 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-r9-headset",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6013",
        "wired_pid": ""
      }
    ],
    "products": [
      "MCHOSE R9"
    ],
    "keywords": "R9 6013 耳机 MCHOSE"
  },
  "vxe-mad-r": {
    "label": "威界 VXE MAD R 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-ff02-17b",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "104D",
        "wired_pid": "103F"
      }
    ],
    "products": [
      "MAD R"
    ],
    "keywords": "MAD R 104D 103F VXE 鼠标"
  },
  "vxe-mad-r-major-plus": {
    "label": "威界 VXE MAD R Major Plus 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-ff02-17b",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1040",
        "wired_pid": "104C"
      }
    ],
    "products": [
      "MAD R MAJOR PLUS"
    ],
    "keywords": "MAD R Major Plus 1040 104C VXE 鼠标"
  },
  "atk-a9-pro-max-8k": {
    "label": "艾泰克 ATK A9 PRO MAX 8K 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1196",
        "wired_pid": ""
      }
    ],
    "keywords": "A9 PRO MAX 8K 艾泰克 ATK"
  },
  "vgn-f1-se": {
    "label": "VGN 蜻蜓 F1 SE 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB50",
        "wired_pid": ""
      }
    ],
    "keywords": "VGN F1 SE 蜻蜓 鼠标"
  },
  "vgn-f2-ultra-plus": {
    "label": "VGN 蜻蜓 F2 Ultra+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f2-compx",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB49",
        "wired_pid": ""
      }
    ],
    "keywords": "VGN F2 Ultra 蜻蜓 鼠标"
  },
  "vgn-master3": {
    "label": "VGN 大师三 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-ryms",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1005",
        "wired_pid": ""
      }
    ],
    "keywords": "VGN 大师三 鼠标"
  },
  "mchose-a5-v2-ultra": {
    "label": "迈从 MCHOSE A5 V2 Ultra 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100C",
        "wired_pid": ""
      }
    ],
    "keywords": "MCHOSE A5 V2 Ultra 迈从 鼠标"
  },
  "mchose-k7-ultra": {
    "label": "迈从 MCHOSE K7 Ultra 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1001",
        "wired_pid": ""
      }
    ],
    "keywords": "MCHOSE K7 Ultra 迈从 鼠标"
  },
  "mchose-v7-pro": {
    "label": "迈从 MCHOSE V7 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "101D",
        "wired_pid": ""
      }
    ],
    "keywords": "MCHOSE V7 Pro 迈从 鼠标"
  },
  "mchose-g98-v3": {
    "label": "迈从 MCHOSE G98 V3 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "keywords": "MCHOSE G98 V3 迈从 鼠标"
  },
  "mchose-a5-ultra": {
    "label": "迈从 MCHOSE A5 Ultra 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "0BDA",
        "pid": "4762",
        "wired_pid": ""
      }
    ],
    "keywords": "MCHOSE A5 Ultra 迈从 鼠标"
  },
  "pulsar-xlite-v3": {
    "label": "派世 Pulsar Xlite V3 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F509",
        "wired_pid": ""
      }
    ],
    "products": [
      "XLITE V3"
    ],
    "keywords": "Pulsar 派世 Xlite V3 鼠标"
  },
  "lamzu-atlantis-4k": {
    "label": "兰族 LAMZU Atlantis 4K 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F510",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F50F",
        "wired_pid": ""
      }
    ],
    "products": [
      "LAMZU"
    ],
    "keywords": "LAMZU 兰族 Atlantis 4K 鼠标"
  },
  "zaopin-zpw-max": {
    "label": "Zaopin ZPW MAX 8K 鼠标",
    "vendor": "Zaopin",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F527",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F524",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F526",
        "wired_pid": ""
      }
    ],
    "products": [
      "ZAOPIN"
    ],
    "keywords": "Zaopin ZPW MAX 鼠标"
  },
  "gravastar-mercury-x": {
    "label": "GravaStar Mercury X 鼠标",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F54B",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F548",
        "wired_pid": ""
      }
    ],
    "products": [
      "MERCURY"
    ],
    "keywords": "GravaStar Mercury 鼠标"
  },
  "redragon-m916": {
    "label": "红龙 Redragon M916 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F54F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F54D",
        "wired_pid": ""
      }
    ],
    "products": [
      "M916"
    ],
    "keywords": "Redragon 红龙 M916 鼠标"
  },
  "ajazz-aj199-4k": {
    "label": "黑爵 AJAZZ AJ199 4K 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F567",
        "wired_pid": ""
      }
    ],
    "products": [
      "AJ199"
    ],
    "keywords": "AJAZZ 黑爵 AJ199 鼠标"
  },
  "lofree-hypace": {
    "label": "洛斐 Lofree Hypace 鼠标",
    "vendor": "Lofree",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB16",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB14",
        "wired_pid": ""
      }
    ],
    "products": [
      "HYPACE"
    ],
    "keywords": "Lofree 洛斐 Hypace 鼠标"
  },
  "attack-shark-r11-ultra": {
    "label": "攻击鲨 Attack Shark R11 Ultra 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB44",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FB43",
        "wired_pid": ""
      }
    ],
    "products": [
      "R11"
    ],
    "keywords": "Attack Shark 攻击鲨 R11 Ultra 鼠标"
  },
  "dark-project-me5": {
    "label": "Dark Project ME5 Pro 鼠标",
    "vendor": "Dark Project",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5BC",
        "wired_pid": ""
      }
    ],
    "products": [
      "ME5"
    ],
    "keywords": "Dark Project ME5 Pro 鼠标"
  },
  "vgn-dragonfly-f1-v2-extreme": {
    "label": "VGN 蜻蜓 F1 V2 Extreme 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-ldms",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A18",
        "wired_pid": ""
      }
    ],
    "products": [
      "F1 V2"
    ],
    "keywords": "VGN 蜻蜓 F1 V2 Extreme 鼠标"
  },
  "vgn-falcon3-extreme": {
    "label": "VGN Falcon 3 Extreme 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-ldms",
    "known_ids": [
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
    "products": [
      "FALCON 3"
    ],
    "keywords": "VGN Falcon 3 Extreme 鼠标"
  },
  "vgn-dragonfly3-pro": {
    "label": "VGN 蜻蜓 3 Pro 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A03",
        "wired_pid": ""
      }
    ],
    "products": [
      "DRAGONFLY 3 PRO"
    ],
    "keywords": "VGN 蜻蜓 3 SE 鼠标"
  },
  "vgn-dragonfly-king": {
    "label": "VGN 蜻蜓 King 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-king",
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
    "products": [
      "KING"
    ],
    "keywords": "VGN 蜻蜓 King 鼠标"
  },
  "gamesir-g7-pro-8k": {
    "label": "盖世小鸡 GameSir G7 Pro 8K 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-report12-f2",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1035",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10C5",
        "wired_pid": "10C6"
      }
    ],
    "products": [
      "G7 PRO"
    ],
    "keywords": "GameSir 盖世小鸡 G7 Pro 8K 手柄"
  },
  "gamesir-g7-pro-editions": {
    "label": "盖世小鸡 GameSir G7 Pro 手柄（0B 查询）",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-report12-0b",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "10B7",
        "wired_pid": "10C7"
      },
      {
        "vid": "3537",
        "pid": "10C8",
        "wired_pid": "10C9"
      },
      {
        "vid": "3537",
        "pid": "10CA",
        "wired_pid": "10CB"
      },
      {
        "vid": "3537",
        "pid": "10CC",
        "wired_pid": "10CD"
      },
      {
        "vid": "3537",
        "pid": "10CE",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10FD",
        "wired_pid": "10FE"
      }
    ],
    "products": [
      "G7 PRO"
    ],
    "keywords": "GameSir 盖世小鸡 G7 Pro 手柄"
  },
  "gamesir-nova-vision": {
    "label": "盖世小鸡 GameSir Nova Vision 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-ff7a",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "10BD",
        "wired_pid": ""
      }
    ],
    "products": [
      "NOVA VISION"
    ],
    "keywords": "GameSir 盖世小鸡 Nova Vision 手柄"
  },
  "lenovo-legion-m6x-s": {
    "label": "联想拯救者 Legion M6X S / SE / L 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m6x",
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
    "products": [
      "M6X"
    ],
    "keywords": "Lenovo 联想 拯救者 Legion M6X 鼠标"
  },
  "lenovo-legion-m6x-pro": {
    "label": "联想拯救者 Legion M6X Pro 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m6x-pro",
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
    "products": [
      "M6X PRO"
    ],
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 鼠标"
  },
  "lenovo-legion-m6x-pro-8k": {
    "label": "联想拯救者 Legion M6X Pro 8K 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m6x-pro-8k",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61E0",
        "wired_pid": ""
      }
    ],
    "products": [
      "M6X PRO 8K"
    ],
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 8K 鼠标"
  },
  "lenovo-voip-headset": {
    "label": "联想 Lenovo 无线 VoIP 耳机",
    "vendor": "联想",
    "icon": "headset",
    "link": "2.4G",
    "profile": "lenovo-voip-headset",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "A07D",
        "wired_pid": ""
      }
    ],
    "products": [
      "VOIP"
    ],
    "keywords": "Lenovo 联想 VoIP 耳机"
  },
  "msi-versa-300-elite": {
    "label": "微星 MSI VERSA 300 Elite 无线鼠标",
    "vendor": "微星 MSI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "msi-versa-300",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "9E22",
        "wired_pid": ""
      }
    ],
    "products": [
      "VERSA 300"
    ],
    "keywords": "MSI 微星 VERSA 300 Elite 鼠标"
  },
  "msi-clutch-gm31": {
    "label": "微星 MSI Clutch GM31 轻量无线鼠标",
    "vendor": "微星 MSI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "msi-clutch-gm31",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "0D3C",
        "wired_pid": "0D3B"
      }
    ],
    "products": [
      "GM31"
    ],
    "keywords": "MSI 微星 Clutch GM31 鼠标"
  },
  "fifine-ht6": {
    "label": "FIFINE HT6 无线耳机",
    "vendor": "FIFINE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "fifine-ht6",
    "known_ids": [
      {
        "vid": "3142",
        "pid": "00C3",
        "wired_pid": ""
      }
    ],
    "products": [
      "HT6"
    ],
    "keywords": "FIFINE HT6 耳机"
  },
  "jabra-link-390": {
    "label": "Jabra Link 390 无线耳机",
    "vendor": "Jabra",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jabra-link-390",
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
    ],
    "products": [
      "JABRA"
    ],
    "keywords": "Jabra 捷波朗 Link 390 Evolve 耳机"
  },
  "steam-controller-2015": {
    "label": "Steam Controller（2015 接收器）",
    "vendor": "Steam",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "steam-controller-2015",
    "known_ids": [
      {
        "vid": "28DE",
        "pid": "1142",
        "wired_pid": ""
      }
    ],
    "products": [
      "STEAM CONTROLLER"
    ],
    "keywords": "Steam Controller 手柄"
  },
  "steam-controller-2026": {
    "label": "Steam Controller（2026 Puck）",
    "vendor": "Steam",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "steam-controller-2026",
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
    "products": [
      "STEAM CONTROLLER"
    ],
    "keywords": "Steam Controller 手柄 Puck Proteus Nereid"
  },
  "nvidia-shield-controller": {
    "label": "NVIDIA SHIELD 手柄",
    "vendor": "NVIDIA",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "nvidia-shield-controller",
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
    "products": [
      "SHIELD"
    ],
    "keywords": "NVIDIA SHIELD 手柄"
  },
  "amazon-luna-controller": {
    "label": "Amazon Luna 手柄",
    "vendor": "Amazon",
    "icon": "gamepad",
    "link": "蓝牙",
    "profile": "amazon-luna-controller",
    "known_ids": [
      {
        "vid": "0171",
        "pid": "0419",
        "wired_pid": ""
      }
    ],
    "products": [
      "LUNA"
    ],
    "keywords": "Amazon Luna 手柄 蓝牙"
  },
  "jbl-quantum-350-810": {
    "label": "JBL Quantum 800 / 810 / 610 / 360 / 350 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      { "vid": "0ECB", "pid": "203E", "wired_pid": "" },
      { "vid": "0ECB", "pid": "205C", "wired_pid": "" },
      { "vid": "0ECB", "pid": "2069", "wired_pid": "" },
      { "vid": "0ECB", "pid": "2115", "wired_pid": "" },
      { "vid": "0ECB", "pid": "206B", "wired_pid": "" }
    ],
    "keywords": "JBL Quantum 800 810 610 360 350 耳机"
  },
  "rapoo-vt2rt-v2": {
    "label": "雷柏 VT2RT V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rapoo-vt2rt-v2",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B20",
        "wired_pid": "4B20"
      }
    ],
    "products": [
      "VT2 RT",
      "VT2RT"
    ],
    "keywords": "VT2RT V2 雷柏 Rapoo 双模 无线 鼠标"
  }
}"#;

fn guess_icon(label: &str) -> String {
    let low = label.to_lowercase();
    if low.contains("键盘") || low.contains("keyboard") {
        "keyboard".to_string()
    } else if low.contains("耳塞") || low.contains("earbuds") {
        "earbuds".to_string()
    } else if low.contains("耳机") || low.contains("headset") || low.contains("audio") {
        "headset".to_string()
    } else if low.contains("手柄") || low.contains("gamepad") {
        "gamepad".to_string()
    } else {
        "mouse".to_string()
    }
}

fn default_link(label: &str) -> String {
    if label.contains("蓝牙") {
        "蓝牙".to_string()
    } else {
        "2.4G".to_string()
    }
}

fn normalize_id(id: &str) -> String {
    id.trim().to_uppercase()
}

fn normalize_model(mut model: Model) -> Option<Model> {
    model.id = model.id.trim().to_string();
    model.label = model.label.trim().to_string();
    model.profile = model.profile.trim().to_lowercase();
    if model.id.is_empty() || model.label.is_empty() || model.profile.is_empty() {
        return None;
    }
    for known in &mut model.known_ids {
        known.vid = normalize_id(&known.vid);
        known.pid = normalize_id(&known.pid);
        known.wired_pid = normalize_id(&known.wired_pid);
    }
    model.known_ids.retain(|known| !known.vid.is_empty());
    if model.icon.is_empty() {
        model.icon = guess_icon(&model.label);
    }
    if model.link.is_empty() {
        model.link = default_link(&model.label);
    }
    model.products = model
        .products
        .into_iter()
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .collect();
    Some(model)
}

fn synthetic(profile: &Profile) -> Model {
    Model {
        id: profile.id.clone(),
        label: profile.label.clone(),
        vendor: profile.vendor.clone(),
        icon: guess_icon(&profile.label),
        link: default_link(&profile.label),
        profile: profile.id.clone(),
        known_ids: profile.known_ids.clone(),
        model_code: profile.model_code,
        products: Vec::new(),
        keywords: profile.keywords.clone(),
    }
}

/// 载入显式型号 + 协议表里没有显式条目的自动型号。
pub fn load(profiles: &HashMap<String, Profile>) -> HashMap<String, Model> {
    let mut models = HashMap::new();
    let mut explicit: HashMap<String, Model> = HashMap::new();
    for text in [MODELS_JSON, COMMUNITY_MODELS_JSON] {
        if let Ok(map) = serde_json::from_str::<HashMap<String, Model>>(text) {
            explicit.extend(map);
        }
    }
    let mut covered: HashSet<String> = HashSet::new();
    for (id, model) in explicit {
        let mut model = model;
        model.id = id;
        if let Some(model) = normalize_model(model) {
            covered.insert(model.profile.clone());
            models.insert(model.id.clone(), model);
        }
    }
    for profile in profiles.values() {
        if covered.contains(&profile.id) {
            continue;
        }
        let model = synthetic(profile);
        models.entry(model.id.clone()).or_insert(model);
    }
    models
}

fn candidate_pids(pid: &str, wired_pid: &str) -> Vec<String> {
    let mut pids = Vec::new();
    for value in [pid, wired_pid] {
        let value = value.trim().to_uppercase();
        if !value.is_empty() && !pids.contains(&value) {
            pids.push(value);
        }
    }
    pids
}

/// 同 VID/PID 的型号候选；精确 PID 优先，没有精确命中时退回同 VID 的通配型号。
pub fn for_ids<'a>(
    vid: &str,
    pid: &str,
    wired_pid: &str,
    table: &'a HashMap<String, Model>,
) -> Vec<&'a Model> {
    let vid = vid.trim().to_uppercase();
    if vid.is_empty() {
        return Vec::new();
    }
    let pids = candidate_pids(pid, wired_pid);
    let mut exact: Vec<&Model> = table
        .values()
        .filter(|model| {
            model
                .known_ids
                .iter()
                .any(|known| known.vid == vid && !known.pid.is_empty() && pids.contains(&known.pid))
        })
        .collect();
    if exact.is_empty() {
        exact = table
            .values()
            .filter(|model| {
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid.is_empty())
            })
            .collect();
    }
    exact.sort_by(|a, b| a.id.cmp(&b.id));
    exact
}

/// 识别优先级：型号码 > 产品名 > 唯一候选；多个候选留给添加窗。
pub fn pick<'a>(
    vid: &str,
    pid: &str,
    wired_pid: &str,
    model_code: Option<u16>,
    product: &str,
    table: &'a HashMap<String, Model>,
) -> ModelPick<'a> {
    let candidates = for_ids(vid, pid, wired_pid, table);
    if candidates.is_empty() {
        return ModelPick {
            candidates,
            selected: None,
        };
    }
    if let Some(code) = model_code {
        let by_code: Vec<&Model> = candidates
            .iter()
            .copied()
            .filter(|model| model.model_code == Some(code))
            .collect();
        if by_code.len() == 1 {
            return ModelPick {
                selected: by_code.first().copied(),
                candidates,
            };
        }
        if !by_code.is_empty() {
            return ModelPick {
                candidates: by_code,
                selected: None,
            };
        }
    }
    let product = product.trim().to_lowercase();
    if !product.is_empty() {
        let scored: Vec<(&Model, usize)> = candidates
            .iter()
            .copied()
            .filter_map(|model| {
                model
                    .products
                    .iter()
                    .filter(|pattern| product.contains(*pattern))
                    .map(String::len)
                    .max()
                    .map(|length| (model, length))
            })
            .collect();
        if let Some(best) = scored.iter().map(|(_, length)| *length).max() {
            let by_product: Vec<&Model> = scored
                .iter()
                .filter(|(_, length)| *length == best)
                .map(|(model, _)| *model)
                .collect();
            if by_product.len() == 1 {
                return ModelPick {
                    selected: by_product.first().copied(),
                    candidates,
                };
            }
            let mut by_product = by_product;
            by_product.sort_by(|a, b| a.id.cmp(&b.id));
            return ModelPick {
                candidates: by_product,
                selected: None,
            };
        }
    }
    if candidates.len() == 1 {
        return ModelPick {
            selected: candidates.first().copied(),
            candidates,
        };
    }
    ModelPick {
        candidates,
        selected: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_expansion_reaches_explicit_models_not_only_their_profiles() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, vid, pid) in [
            ("vxe-mad-r-major-plus", "373B", "1040"),
            ("scyrox-8k", "3554", "F5F7"),
            ("pulsar-link-8k", "3710", "3414"),
            ("lamzu-inca", "37B0", "0009"),
            ("mchose-a7-v3-pro", "3837", "1014"),
            ("mchose-g87-v2", "3837", "3033"),
            ("mchose-v9-turbo-plus", "291D", "385D"),
            ("rapoo-vt2rt-v2", "24AE", "1B20"),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            let matches = model
                .known_ids
                .iter()
                .any(|known| known.vid == vid && known.pid == pid);
            let (lookup_profiles, errors) = crate::battery::profiles::load(&[]);
            assert!(errors.is_empty(), "{errors:?}");
            let assigned = crate::battery::profiles::for_ids(vid, pid, "", &lookup_profiles)
                .map(|profile| profile.id.as_str());
            assert!(
                matches && assigned == Some(model.profile.as_str()),
                "{id} 须通过同一 PID 认领并读到 {profile}，实际为 {assigned:?}",
                profile = model.profile
            );
        }
    }

    #[test]
    fn loads_community_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        assert!(models.contains_key("atk-a9-ultimate"));
        assert!(models.contains_key("mchose-g87-v2"));
        assert!(models.contains_key("mchose-v9-turbo-plus"));
        assert!(models.contains_key("mchose-v9-pro2"));
        assert!(models.contains_key("mchose-r9"));
        assert!(models.contains_key("vxe-mad-r"));
        assert!(models.contains_key("rapoo-vt2rt-v2"));
        assert_eq!(models["mchose-g87-v2"].profile, "mchose-qhw-keyboard");
        assert_eq!(models["mchose-x9"].profile, "mchose-v9-headset");
        assert_eq!(models["mchose-v9-pro2"].profile, "mchose-v9-pro2-headset");
        assert_eq!(models["vxe-mad-r"].profile, "compx-ff02-17b");
        assert_eq!(models["rapoo-vt2rt-v2"].profile, "rapoo-vt2rt-v2");
    }

    #[test]
    fn batch_2026_12_04_models_resolve_to_their_profiles() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        // 补 PID 时新建的型号：显式型号的 known_ids 独立于协议表，
        // 不建型号的话这些 PID 在添加页扫不到。
        for (id, profile, vid, pid) in [
            ("atk-a9-pro-max-8k", "atk-f1-family", "373B", "1196"),
            ("vgn-f1-se", "vgn-f1-pro", "3554", "FB50"),
            ("vgn-f2-ultra-plus", "vgn-f2-compx", "3554", "FB49"),
            ("vgn-master3", "vgn-ryms", "391D", "1005"),
            ("mchose-a5-v2-ultra", "mchose-a7-v3", "3837", "100C"),
            ("mchose-k7-ultra", "mchose-a7-v3", "3837", "1001"),
            ("mchose-v7-pro", "mchose-a7-v3", "3837", "101D"),
            ("mchose-g98-v3", "mchose-a7-v3", "3837", "1015"),
            ("mchose-a5-ultra", "mchose-a7-v3", "0BDA", "4762"),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, profile, "{id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid == pid),
                "{id} 应认领 {vid}:{pid}"
            );
        }
    }

    #[test]
    fn community3_passive_profiles_get_synthetic_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        // 没有显式型号的协议由 synthetic() 自动生成，known_ids 继承协议表。
        for id in [
            "dualsense-usb-passive",
            "dualshock4-usb-passive",
            "eightbitdo-passive",
            "sony-pulse-passive",
            "jbl-quantum-passive",
            "rapoo-vt3pro-passive",
            "mchose-a7v2-input-passive",
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, id);
            assert!(!model.known_ids.is_empty(), "{id} 应继承协议表的 known_ids");
        }
    }
}
