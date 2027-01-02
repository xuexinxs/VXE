//! 设备型号目录：描述“这是哪台设备”，与“怎么读”的协议库分开。
//!
//! 每个型号一条独立信息（名称、厂商、图标、VID/PID、型号码、默认协议、
//! 产品名匹配串）。多个型号可以共用同一份读取协议；VID:PID 被共用时，
//! 扫描会返回多个候选，由添加窗让用户选择。
//!
//! 没有显式条目的协议会自动生成一条同 id 的型号（名称取协议名），
//! 保证旧协议始终有可展示的设备身份；常用共用型号在 `MODELS_JSON` 里拆开。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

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
    /// 协议自报身份码集合：CompX 0x10 的 CID/MID、MCHOSE 0x0900 的配对本体 PID 等。
    /// 仅当读取到的身份码精确命中集合中的值时才自动选中本型号。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identity_codes: Vec<u16>,
    /// HID 产品串匹配片段（不区分大小写）；空 = 不参与产品名匹配。
    #[serde(default)]
    pub products: Vec<String>,
    #[serde(default)]
    pub keywords: String,
    /// 有线接入时的 VID（空 = 与 `known_ids` 的 VID 相同）。
    #[serde(default)]
    pub wired_vid: String,
    /// 通过设备名称识别有线接入（没有固定 VID/PID 的 USB 音频设备等）。
    #[serde(default)]
    pub wired_match: String,
    /// 无线接收器的 VID/PID（无固定 HID 身份的 XInput 等设备识别 2.4G）。
    #[serde(default)]
    pub wireless_vid: String,
    #[serde(default)]
    pub wireless_pid: String,
    /// 蓝牙连接时匹配的 PnP 设备名称关键词，多个关键词用逗号分隔。
    #[serde(default)]
    pub bt_match: String,
}

impl Model {
    #[must_use]
    pub fn matches_identity(&self, code: u16) -> bool {
        self.model_code == Some(code) || self.identity_codes.contains(&code)
    }

    #[must_use]
    pub fn matches_product(&self, product: &str) -> bool {
        let product = product.trim().to_ascii_lowercase();
        !product.is_empty()
            && self.products.iter().any(|pattern| {
                let pattern = pattern.trim();
                !pattern.is_empty() && product.contains(&pattern.to_ascii_lowercase())
            })
    }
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
    #[serde(default)]
    pub wired_vid: String,
    #[serde(default)]
    pub wired_pid: String,
    #[serde(default)]
    pub wired_match: String,
    #[serde(default)]
    pub wireless_vid: String,
    #[serde(default)]
    pub wireless_pid: String,
    #[serde(default)]
    pub bt_match: String,
    /// 下拉搜索附加命中文本（VID:PID、连接方式、协议 id）。
    #[serde(default)]
    pub search: String,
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
    let mut choice = choice_for(model, "", "");
    choice.wired_pid = model
        .known_ids
        .iter()
        .find(|known| !known.wired_pid.is_empty())
        .map(|known| known.wired_pid.clone())
        .unwrap_or_default();
    choice
}

/// 按当前扫描到的 VID/PID 生成型号选项：只带出与本次连接匹配的 `wired_pid`，
/// 避免共用 VID 的多连接型号把别的有线 PID 套到当前无线设备上。
pub fn choice_for(model: &Model, vid: &str, pid: &str) -> ModelChoice {
    let mut search = Vec::new();
    for known in &model.known_ids {
        for pid in [known.pid.trim(), known.wired_pid.trim()] {
            if !known.vid.trim().is_empty() && !pid.is_empty() {
                let pair = format!("{}:{}", known.vid.trim(), pid);
                if !search.contains(&pair) {
                    search.push(pair);
                }
            }
        }
    }
    for value in [model.link.trim(), model.profile.trim()] {
        if !value.is_empty() && !search.iter().any(|item| item == value) {
            search.push(value.to_owned());
        }
    }
    let vid = vid.trim();
    let pid = pid.trim();
    let wired_pid = if vid.is_empty() || pid.is_empty() {
        String::new()
    } else {
        model
            .known_ids
            .iter()
            .find(|known| {
                known.vid.eq_ignore_ascii_case(vid)
                    && (known.pid.eq_ignore_ascii_case(pid)
                        || (!known.wired_pid.is_empty()
                            && known.wired_pid.eq_ignore_ascii_case(pid)))
            })
            .map(|known| known.wired_pid.trim().to_owned())
            .unwrap_or_default()
    };
    ModelChoice {
        id: model.id.clone(),
        label: model.label.clone(),
        vendor: model.vendor.clone(),
        keywords: model.keywords.clone(),
        profile: model.profile.clone(),
        icon: model.icon.clone(),
        link: model.link.clone(),
        wired_vid: model.wired_vid.clone(),
        wired_pid,
        wired_match: model.wired_match.clone(),
        wireless_vid: model.wireless_vid.clone(),
        wireless_pid: model.wireless_pid.clone(),
        bt_match: model.bt_match.clone(),
        search: search.join(" "),
    }
}

/// 显式型号 id → 默认 profile id 的静态映射（不依赖 profile 表，供 `for_device` 优先按型号选协议）。
///
/// 仅当型号的 `known_ids` 为空（未限定 ID）或覆盖当前设备 VID/PID 时才采用其默认协议，
/// 避免旧配置里残留/选错的型号（如 373B:11D9 配成只支持 10D8 的 ATK X1 Holtek）抢走
/// 能按 VID:PID 正常解析的协议。
pub fn profile_for_model(
    model_id: &str,
    vid: &str,
    pid: &str,
    wired_pid: &str,
) -> Option<&'static str> {
    struct Entry {
        profile: String,
        known_ids: Vec<KnownId>,
    }
    static MAP: OnceLock<HashMap<String, Entry>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for text in [MODELS_JSON, COMMUNITY_MODELS_JSON] {
            let Ok(entries) = serde_json::from_str::<HashMap<String, serde_json::Value>>(text)
            else {
                continue;
            };
            for (id, value) in entries {
                let Some(profile) = value.get("profile").and_then(|value| value.as_str()) else {
                    continue;
                };
                let profile = profile.trim().to_lowercase();
                if profile.is_empty() {
                    continue;
                }
                let known_ids = value
                    .get("known_ids")
                    .cloned()
                    .and_then(|value| serde_json::from_value::<Vec<KnownId>>(value).ok())
                    .unwrap_or_default();
                map.insert(id, Entry { profile, known_ids });
            }
        }
        map
    });
    let entry = map.get(model_id.trim())?;
    let vid = vid.trim().to_uppercase();
    let pids = super::candidate_pids(pid, wired_pid);
    if !vid.is_empty()
        && !pids.is_empty()
        && !entry.known_ids.is_empty()
        && !entry.known_ids.iter().any(|known| {
            if known.vid.trim().to_uppercase() != vid {
                return false;
            }
            let known_pid = known.pid.trim().to_uppercase();
            let known_wired = known.wired_pid.trim().to_uppercase();
            (known_pid.is_empty() && known_wired.is_empty())
                || pids
                    .iter()
                    .any(|p| p == &known_pid || (!known_wired.is_empty() && p == &known_wired))
        })
    {
        return None;
    }
    Some(entry.profile.as_str())
}

/// 显式拆分的型号。未列出的协议自动生成同 id 型号。
const MODELS_JSON: &str = r#"{
  "rainy75-keyboard": {
    "label": "WOB Rainy 75 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rainy75-keyboard",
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
    "products": [
      "RAINY 75",
      "RAINY75",
      "WIRELESS GAMING KEYBOARD"
    ],
    "keywords": "WOB Rainy 75 键盘 WOB / PMO 320F 5088"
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
    "identity_codes": [
      523,
      524,
      569,
      579,
      639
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
    "identity_codes": [
      584
    ],
    "products": [
      "V3"
    ],
    "keywords": "V3 NK 蜻蜓 Dragonfly VXE"
  },
  "mchose-g75-pro": {
    "label": "迈从 MCHOSE G75 Pro 键盘",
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
    "label": "迈从 MCHOSE Z75S 键盘",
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
    "label": "迈从 MCHOSE K99 键盘",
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
      },
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "model_code": 119,
    "products": [
      "K99"
    ],
    "keywords": "K99 迈从 05AC 024F 0x0077"
  },
  "mchose-gx87": {
    "label": "迈从 MCHOSE GX87 键盘",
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
    "label": "迈从 MCHOSE G75 键盘",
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
      },
      {
        "vid": "03F0",
        "pid": "069F",
        "wired_pid": ""
      }
    ],
    "products": [
      "CLOUD II"
    ],
    "keywords": "Cloud II Core HyperX Wireless 069F"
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
    "label": "迈从 MCHOSE A7 V3 Pro 鼠标",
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
    "label": "迈从 MCHOSE A7 V3 Ultra+ 鼠标",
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
    "label": "钛度 TAIDU TSG809 鼠标",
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
    "label": "钛度 TAIDU HJSDZHI S1-V2 鼠标",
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
  },
  "xbox-elite-series-1": {
    "label": "微软 Xbox 精英手柄 1 代",
    "vendor": "微软 Microsoft",
    "icon": "gamepad",
    "link": "手柄",
    "profile": "wgi",
    "known_ids": [
      {
        "vid": "045E",
        "pid": "02E3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "微软 Microsoft Xbox 精英手柄 1 代 Elite Wireless Controller Series 1 One Elite 045E 02E3 手柄"
  },
  "xbox-elite-series-2": {
    "label": "微软 Xbox 精英手柄 2 代",
    "vendor": "微软 Microsoft",
    "icon": "gamepad",
    "link": "手柄",
    "profile": "wgi",
    "known_ids": [
      {
        "vid": "045E",
        "pid": "0B00",
        "wired_pid": ""
      },
      {
        "vid": "045E",
        "pid": "0B05",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "微软 Microsoft Xbox 精英手柄 2 代 青春版 Core Elite Wireless Controller Series 2 045E 0B00 0B05 手柄"
  }
}"#;

/// A/B 扩充型号：补充多型号共用 profile 的具体型号名，避免全部落到协议名。
const COMMUNITY_MODELS_JSON: &str = r#"
{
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
      },
      {
        "vid": "373B",
        "pid": "11D9",
        "wired_pid": ""
      }
    ],
    "products": [
      "a9 ultimate"
    ],
    "keywords": "A9 Ultimate 艾泰克 ATK",
    "id": "atk-a9-ultimate"
  },
  "atk-f1-v2": {
    "label": "艾泰克 ATK F1 V2 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11D9",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 v2",
      "f1v2"
    ],
    "keywords": "ATK 艾泰克 F1 V2 烈空 鼠标 11D9",
    "id": "atk-f1-v2"
  },
  "atk-x1-v2": {
    "label": "艾泰克 ATK X1 V2 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-f1-family",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11D9",
        "wired_pid": ""
      }
    ],
    "products": [
      "x1 v2",
      "x1v2"
    ],
    "keywords": "ATK 艾泰克 X1 V2 烈空 鼠标 11D9",
    "id": "atk-x1-v2"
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
      "zero"
    ],
    "keywords": "Zero 艾泰克 ATK",
    "id": "atk-zero"
  },
  "atk-u2-se": {
    "label": "艾泰克 ATK 烈空 U2 SE 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "烈空 U2 SE NK 星闪 Nearlink ATK",
    "id": "atk-u2-se"
  },
  "atk-u2": {
    "label": "艾泰克 ATK 烈空 U2 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "烈空 U2 NK 星闪 Nearlink ATK",
    "id": "atk-u2"
  },
  "atk-u2-plus": {
    "label": "艾泰克 ATK 烈空 U2 Plus 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": "126C"
      }
    ],
    "products": [],
    "keywords": "烈空 U2 Plus NK 星闪 Nearlink ATK",
    "id": "atk-u2-plus"
  },
  "atk-a9-nk": {
    "label": "艾泰克 ATK A9 NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10C9",
        "wired_pid": ""
      }
    ],
    "identity_codes": [
      596
    ],
    "products": [],
    "keywords": "A9 NK 蜻蜓 星闪 Nearlink 艾泰克 ATK 鼠标 373B 10C9",
    "id": "atk-a9-nk"
  },
  "atk-u2-ultra": {
    "label": "艾泰克 ATK 烈空 U2 Ultra 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vxe-v3-nk",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "111A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "烈空 U2 Ultra 8K ATK",
    "id": "atk-u2-ultra"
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
        "wired_pid": "F506"
      }
    ],
    "products": [
      "f1 pro"
    ],
    "keywords": "F1 Pro 4K VGN 蜻蜓",
    "id": "vgn-f1-pro-4k"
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
      "f1 pro"
    ],
    "keywords": "F1 Pro 有线 VGN 蜻蜓 有线鼠标",
    "id": "vgn-f1-pro-wired"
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
      "f2"
    ],
    "keywords": "F2 大师 VGN 蜻蜓",
    "id": "vgn-f2-master"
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
      "f2 pro max"
    ],
    "keywords": "F2 Pro Max VGN 蜻蜓",
    "id": "vgn-f2-pro-max"
  },
  "mchose-g87-v2": {
    "label": "迈从 MCHOSE G87 V2 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-glw-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "3033",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MCHOSE 迈从 G87 V2 3033 键盘",
    "id": "mchose-g87-v2"
  },
  "mchose-kb-41e4": {
    "label": "迈从 MCHOSE 41E4 键盘接收器",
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
    "keywords": "41E4 接收器 迈从 MCHOSE 键盘接收器",
    "id": "mchose-kb-41e4"
  },
  "mchose-v9-turbo-plus": {
    "label": "迈从 MCHOSE V9 Turbo+ 耳机",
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
      "v9 turbo+"
    ],
    "keywords": "V9 Turbo+ 迈从",
    "id": "mchose-v9-turbo-plus"
  },
  "mchose-v9-turbo": {
    "label": "迈从 MCHOSE V9 Turbo 耳机（3837:600D）",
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
      "v9 turbo"
    ],
    "keywords": "迈从 MCHOSE V9 Turbo 耳机（3837:600D） 3837 600D",
    "id": "mchose-v9-turbo"
  },
  "mchose-x9": {
    "label": "迈从 MCHOSE X9 耳机",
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
      "x9"
    ],
    "keywords": "X9 迈从",
    "id": "mchose-x9"
  },
  "mchose-v9-pro2": {
    "label": "迈从 MCHOSE V9 Pro 2 耳机",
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
      "mchose v9 pro 2"
    ],
    "keywords": "V9 Pro 2 V9PRO2 6011 耳机 MCHOSE",
    "id": "mchose-v9-pro2"
  },
  "mchose-r9": {
    "label": "迈从 MCHOSE R9 耳机",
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
      "mchose r9"
    ],
    "keywords": "R9 6013 耳机 MCHOSE",
    "id": "mchose-r9"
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
      "mad r"
    ],
    "keywords": "MAD R 104D 103F VXE 鼠标",
    "id": "vxe-mad-r"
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
      "mad r major plus"
    ],
    "keywords": "MAD R Major Plus 1040 104C VXE 鼠标",
    "id": "vxe-mad-r-major-plus"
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
    "keywords": "A9 PRO MAX 8K 艾泰克 ATK",
    "id": "atk-a9-pro-max-8k",
    "products": []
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
    "keywords": "VGN F1 SE 蜻蜓 鼠标",
    "id": "vgn-f1-se",
    "products": []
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
    "keywords": "VGN F2 Ultra 蜻蜓 鼠标",
    "id": "vgn-f2-ultra-plus",
    "products": []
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
    "keywords": "VGN 大师三 鼠标",
    "id": "vgn-master3",
    "products": []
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
    "keywords": "MCHOSE A5 V2 Ultra 迈从 鼠标",
    "id": "mchose-a5-v2-ultra",
    "products": []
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
    "keywords": "MCHOSE K7 Ultra 迈从 鼠标",
    "id": "mchose-k7-ultra",
    "products": []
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
    "keywords": "MCHOSE V7 Pro 迈从 鼠标",
    "id": "mchose-v7-pro",
    "products": []
  },
  "mchose-g98-v3": {
    "label": "迈从 MCHOSE G98 V3 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-qhw-0900-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "identity_codes": [
      8229,
      8230
    ],
    "products": [
      "g98 v3",
      "g98v3"
    ],
    "keywords": "迈从 MCHOSE G98 V3 键盘 G98V3 3837 1015 0x2025 2025",
    "id": "mchose-g98-v3"
  },
  "mchose-k87-v3": {
    "label": "迈从 MCHOSE K87 V3 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-qhw-0900-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "identity_codes": [
      8227,
      8228
    ],
    "products": [
      "k87 v3",
      "k87v3"
    ],
    "keywords": "迈从 MCHOSE K87 V3 键盘 K87V3 3837 1015 0x2023 2023",
    "id": "mchose-k87-v3"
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
    "keywords": "MCHOSE A5 Ultra 迈从 鼠标",
    "id": "mchose-a5-ultra",
    "products": []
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
      "xlite v3"
    ],
    "keywords": "Pulsar 派世 Xlite V3 鼠标",
    "id": "pulsar-xlite-v3"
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
      "lamzu"
    ],
    "keywords": "LAMZU 兰族 Atlantis 4K 鼠标",
    "id": "lamzu-atlantis-4k"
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
      }
    ],
    "products": [
      "zaopin"
    ],
    "keywords": "Zaopin ZPW MAX 鼠标",
    "id": "zaopin-zpw-max"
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
      "mercury"
    ],
    "keywords": "GravaStar Mercury 鼠标",
    "id": "gravastar-mercury-x"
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
      "m916"
    ],
    "keywords": "Redragon 红龙 M916 鼠标",
    "id": "redragon-m916"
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
      "aj199"
    ],
    "keywords": "AJAZZ 黑爵 AJ199 鼠标",
    "id": "ajazz-aj199-4k"
  },
  "lofree-hypace": {
    "label": "洛斐 Lofree Hypace 鼠标",
    "vendor": "洛斐 Lofree",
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
      "hypace"
    ],
    "keywords": "洛斐 Lofree Hypace 鼠标 3554 FB16 FB14",
    "id": "lofree-hypace"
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
      "r11"
    ],
    "keywords": "Attack Shark 攻击鲨 R11 Ultra 鼠标",
    "id": "attack-shark-r11-ultra"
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
      "me5"
    ],
    "keywords": "Dark Project ME5 Pro 鼠标",
    "id": "dark-project-me5"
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
      "f1 v2"
    ],
    "keywords": "VGN 蜻蜓 F1 V2 Extreme 鼠标",
    "id": "vgn-dragonfly-f1-v2-extreme"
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
      "falcon 3"
    ],
    "keywords": "VGN Falcon 3 Extreme 鼠标",
    "id": "vgn-falcon3-extreme"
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
      "dragonfly 3 pro"
    ],
    "keywords": "VGN 蜻蜓 3 SE 鼠标",
    "id": "vgn-dragonfly3-pro"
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
      "king"
    ],
    "keywords": "VGN 蜻蜓 King 鼠标",
    "id": "vgn-dragonfly-king"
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
      "g7 pro"
    ],
    "keywords": "GameSir 盖世小鸡 G7 Pro 8K 手柄",
    "id": "gamesir-g7-pro-8k"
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
      "g7 pro"
    ],
    "keywords": "盖世小鸡 GameSir G7 Pro 手柄（0B 查询） 3537 10B7 10C7 10C8 10C9 10CA 10CB 10CC 10CD 10CE 10FD 10FE",
    "id": "gamesir-g7-pro-editions"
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
      },
      {
        "vid": "3537",
        "pid": "1141",
        "wired_pid": ""
      }
    ],
    "products": [
      "nova vision"
    ],
    "keywords": "GameSir 盖世小鸡 Nova Vision 手柄",
    "id": "gamesir-nova-vision"
  },
  "lenovo-legion-m6x-s": {
    "id": "lenovo-legion-m6x-s",
    "label": "联想拯救者 Legion M6X S 鼠标",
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
      "m6x s"
    ],
    "keywords": "联想拯救者 Legion M6X S 鼠标 联想 拯救者"
  },
  "lenovo-legion-m6x-se": {
    "id": "lenovo-legion-m6x-se",
    "label": "联想拯救者 Legion M6X SE 鼠标",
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
      "m6x se"
    ],
    "keywords": "联想拯救者 Legion M6X SE 鼠标 联想 拯救者"
  },
  "lenovo-legion-m6x-l": {
    "id": "lenovo-legion-m6x-l",
    "label": "联想拯救者 Legion M6X L 鼠标",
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
      "m6x l"
    ],
    "keywords": "联想拯救者 Legion M6X L 鼠标 联想 拯救者"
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
      "m6x pro"
    ],
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 鼠标",
    "id": "lenovo-legion-m6x-pro"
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
      "m6x pro 8k"
    ],
    "keywords": "Lenovo 联想 拯救者 Legion M6X Pro 8K 鼠标",
    "id": "lenovo-legion-m6x-pro-8k"
  },
  "lenovo-voip-headset": {
    "label": "联想 Lenovo 无线 VoIP 耳机",
    "vendor": "联想 Lenovo",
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
      "voip"
    ],
    "keywords": "联想 Lenovo 无线 VoIP 耳机 17EF A07D",
    "id": "lenovo-voip-headset"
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
      "versa 300"
    ],
    "keywords": "MSI 微星 VERSA 300 Elite 鼠标",
    "id": "msi-versa-300-elite"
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
      "gm31"
    ],
    "keywords": "MSI 微星 Clutch GM31 鼠标",
    "id": "msi-clutch-gm31"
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
      "ht6"
    ],
    "keywords": "FIFINE HT6 耳机",
    "id": "fifine-ht6"
  },
  "jabra-link-390": {
    "label": "捷波朗 Jabra Link 390 无线耳机",
    "vendor": "捷波朗 Jabra",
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
      "jabra"
    ],
    "keywords": "捷波朗 Jabra Link 390 无线耳机 0B0E 2E50 2E51 2E56 2E57",
    "id": "jabra-link-390"
  },
  "steam-controller-2015": {
    "label": "Steam 控制器（2015 接收器）",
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
      "steam controller"
    ],
    "keywords": "Steam Controller 手柄",
    "id": "steam-controller-2015"
  },
  "steam-controller-2026": {
    "label": "Steam 控制器（2026 Puck）",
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
      "steam controller"
    ],
    "keywords": "Steam Controller 手柄 Puck Proteus Nereid",
    "id": "steam-controller-2026"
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
      "shield"
    ],
    "keywords": "NVIDIA SHIELD 手柄",
    "id": "nvidia-shield-controller"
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
      "luna"
    ],
    "keywords": "Amazon Luna 手柄 蓝牙",
    "id": "amazon-luna-controller"
  },
  "jbl-quantum-800": {
    "id": "jbl-quantum-800",
    "label": "JBL Quantum 800 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "203E",
        "wired_pid": ""
      }
    ],
    "products": [
      "quantum 800"
    ],
    "keywords": "JBL Quantum 800 耳机 JBL"
  },
  "jbl-quantum-810": {
    "id": "jbl-quantum-810",
    "label": "JBL Quantum 810 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "2069",
        "wired_pid": ""
      }
    ],
    "products": [
      "quantum 810"
    ],
    "keywords": "JBL Quantum 810 耳机 JBL"
  },
  "jbl-quantum-610": {
    "id": "jbl-quantum-610",
    "label": "JBL Quantum 610 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "205C",
        "wired_pid": ""
      }
    ],
    "products": [
      "quantum 610"
    ],
    "keywords": "JBL Quantum 610 耳机 JBL"
  },
  "jbl-quantum-360": {
    "id": "jbl-quantum-360",
    "label": "JBL Quantum 360 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "2115",
        "wired_pid": ""
      }
    ],
    "products": [
      "quantum 360"
    ],
    "keywords": "JBL Quantum 360 耳机 JBL"
  },
  "vgn-v98-pro": {
    "label": "VGN V98 Pro 键盘",
    "vendor": "VGN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "vgn-v98-kb",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": ""
      }
    ],
    "products": [
      "v98"
    ],
    "keywords": "VGN V98 Pro 键盘",
    "id": "vgn-v98-pro"
  },
  "wob-wave75": {
    "label": "WOB Wave75 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rainy75-keyboard",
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
    "products": [
      "wave 75",
      "wave75"
    ],
    "keywords": "WOB Wave75 键盘 WOB / PMO 320F 5088",
    "id": "wob-wave75"
  },
  "mchose-g87-v2-1k": {
    "label": "迈从 MCHOSE G87 V2 1K 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "201B",
        "wired_pid": ""
      }
    ],
    "products": [
      "g87"
    ],
    "keywords": "G87 V2 1K 201B 迈从",
    "id": "mchose-g87-v2-1k"
  },
  "mchose-g98-v2": {
    "id": "mchose-g98-v2",
    "label": "迈从 MCHOSE G98 V2 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb-ff04",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "2004",
        "wired_pid": ""
      }
    ],
    "products": [
      "g98 v2"
    ],
    "keywords": "迈从 MCHOSE G98 V2 键盘 迈从 MCHOSE"
  },
  "mchose-g98-pro": {
    "id": "mchose-g98-pro",
    "label": "迈从 MCHOSE G98 Pro 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb-ff04",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "2004",
        "wired_pid": ""
      }
    ],
    "products": [
      "g98 pro"
    ],
    "keywords": "迈从 MCHOSE G98 Pro 键盘 迈从 MCHOSE"
  },
  "eweadn-x87": {
    "label": "前行者 EWEADN X87 键盘",
    "vendor": "前行者 EWEADN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "eweadn-x87",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "products": [
      "x87"
    ],
    "keywords": "EWEADN 前行者 X87 键盘",
    "id": "eweadn-x87"
  },
  "eweadn-x87-pro": {
    "label": "前行者 EWEADN X87 Pro 键盘",
    "vendor": "前行者 EWEADN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "eweadn-x87",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "products": [
      "x87 pro"
    ],
    "keywords": "EWEADN 前行者 X87 Pro 键盘",
    "id": "eweadn-x87-pro"
  },
  "aula-hero68-air": {
    "label": "狼蛛 AULA HERO 68 Air 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hero68-air",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "106C",
        "wired_pid": ""
      }
    ],
    "products": [
      "hero 68",
      "hero68"
    ],
    "keywords": "AULA 狼蛛 HERO 68 Air 键盘",
    "id": "aula-hero68-air"
  },
  "eweadn-x98-pro": {
    "label": "前行者 EWEADN X98 Pro 键盘",
    "vendor": "前行者 EWEADN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hero68-air",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "106C",
        "wired_pid": ""
      }
    ],
    "products": [
      "x98"
    ],
    "keywords": "EWEADN 前行者 X98 Pro 8K 键盘",
    "id": "eweadn-x98-pro"
  },
  "xiberia-k03s": {
    "label": "西伯利亚 XIBERIA K03S Wireless 7.1 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-k03s",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "C001",
        "wired_pid": ""
      }
    ],
    "products": [
      "k03s",
      "k02s pro",
      "k05s",
      "s21"
    ],
    "keywords": "XIBERIA 西伯利亚 K03S 耳机",
    "id": "xiberia-k03s"
  },
  "xiberia-ds-receiver": {
    "label": "西伯利亚 XIBERIA DS 接收器（36F9:AA22）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "x7-crociris",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "AA22",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "西伯利亚 XIBERIA DS 接收器 X7 X7 Pro Max X7 Ultra Max X7S 36F9 AA22 鼠标",
    "id": "xiberia-ds-receiver"
  },
  "xiberia-m7": {
    "label": "西伯利亚 XIBERIA M7 鼠标",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "x7-crociris",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "1111",
        "wired_pid": "1112"
      }
    ],
    "products": [],
    "keywords": "西伯利亚 XIBERIA M7 鼠标 3554 1111 1112",
    "id": "xiberia-m7"
  },
  "wob-zen65": {
    "label": "WOB Zen65 RGB 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "zen65-wobhub",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3025",
        "wired_pid": ""
      }
    ],
    "products": [
      "zen65"
    ],
    "keywords": "WOB Zen65 RGB 键盘 WOB / PMO 36B0 3025",
    "id": "wob-zen65"
  },
  "leobog-k98-pro": {
    "label": "凌豹 LEOBOG K98 Pro 键盘",
    "vendor": "凌豹 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0150",
        "wired_pid": ""
      }
    ],
    "products": [
      "k98"
    ],
    "keywords": "凌豹 K98 Pro 0150 键盘",
    "id": "leobog-k98-pro"
  },
  "mchose-v9-pro": {
    "label": "迈从 MCHOSE V9 PRO 耳机（291D:385D）",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "291D",
        "pid": "385D",
        "wired_pid": ""
      }
    ],
    "products": [
      "mchose v9 pro",
      "v9 pro"
    ],
    "keywords": "迈从 MCHOSE V9 PRO 耳机（291D:385D） 291D 385D",
    "id": "mchose-v9-pro"
  },
  "mchose-s9-pro": {
    "label": "迈从 MCHOSE S9 PRO 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "291D",
        "pid": "385D",
        "wired_pid": ""
      }
    ],
    "products": [
      "mchose s9 pro",
      "s9 pro"
    ],
    "keywords": "S9 PRO 耳机 迈从 不支持电量",
    "id": "mchose-s9-pro"
  },
  "mchose-g9": {
    "label": "迈从 MCHOSE G9 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "291D",
        "pid": "385D",
        "wired_pid": ""
      }
    ],
    "products": [
      "mchose g9",
      "g9"
    ],
    "keywords": "G9 耳机 迈从 不支持电量",
    "id": "mchose-g9"
  },
  "mchose-v9": {
    "label": "迈从 MCHOSE V9 耳机",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "291D",
        "pid": "385D",
        "wired_pid": ""
      }
    ],
    "products": [
      "mchose v9"
    ],
    "keywords": "V9 耳机 迈从 不支持电量",
    "id": "mchose-v9"
  },
  "razer-viper-v2-pro": {
    "label": "雷蛇 Razer Viper V2 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00A6",
        "wired_pid": "00A5"
      }
    ],
    "products": [
      "viper v2 pro",
      "viper v2"
    ],
    "keywords": "雷蛇 Razer Viper V2 Pro 鼠标 毒蝰 Viper V2 Pro 无线鼠标 1532 00A5 00A6",
    "id": "razer-viper-v2-pro"
  },
  "audeze-maxwell-xbox": {
    "id": "audeze-maxwell-xbox",
    "label": "奥帝兹 Audeze Maxwell Xbox 耳机",
    "vendor": "奥帝兹 Audeze",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "3329",
        "pid": "4B18",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B1E",
        "wired_pid": ""
      }
    ],
    "products": [
      "maxwell xbox"
    ],
    "keywords": "奥帝兹 Audeze Maxwell Xbox 耳机 3329 4B18 4B1E",
    "icon": "headset"
  },
  "skullcandy-plyr": {
    "id": "skullcandy-plyr",
    "label": "骷髅头 Skullcandy PLYR 耳机",
    "vendor": "骷髅头 Skullcandy",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "34F0",
        "pid": "3210",
        "wired_pid": ""
      },
      {
        "vid": "34F0",
        "pid": "3311",
        "wired_pid": ""
      }
    ],
    "products": [
      "plyr"
    ],
    "keywords": "Skullcandy PLYR 骷髅头 3210 3311"
  },
  "skullcandy-crusher-plyr-720": {
    "id": "skullcandy-crusher-plyr-720",
    "label": "骷髅头 Skullcandy Crusher PLYR 720 耳机",
    "vendor": "骷髅头 Skullcandy",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "34F0",
        "pid": "5310",
        "wired_pid": ""
      }
    ],
    "products": [
      "plyr 720",
      "crusher"
    ],
    "keywords": "Crusher PLYR 720 骷髅头"
  },
  "endorfy-viro": {
    "id": "endorfy-viro",
    "label": "ENDORFY Viro Wireless 耳机",
    "vendor": "ENDORFY",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "0072",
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
    "products": [
      "viro"
    ],
    "keywords": "ENDORFY Viro Wireless 0072 00EE 00F0"
  },
  "audeze-maxwell": {
    "id": "audeze-maxwell",
    "label": "奥帝兹 Audeze Maxwell 耳机",
    "vendor": "奥帝兹 Audeze",
    "icon": "headset",
    "link": "2.4G",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "3329",
        "pid": "4B19",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4B1A",
        "wired_pid": ""
      }
    ],
    "products": [
      "maxwell wireless"
    ],
    "keywords": "奥帝兹 Audeze Maxwell 耳机 3329 4B19 4B1A"
  },
  "audeze-maxwell-2": {
    "id": "audeze-maxwell-2",
    "label": "奥帝兹 Audeze Maxwell 2 耳机",
    "vendor": "奥帝兹 Audeze",
    "icon": "headset",
    "link": "2.4G",
    "profile": "audeze-maxwell",
    "known_ids": [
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
        "pid": "4BA8",
        "wired_pid": ""
      },
      {
        "vid": "3329",
        "pid": "4BA9",
        "wired_pid": ""
      }
    ],
    "products": [
      "maxwell 2"
    ],
    "keywords": "奥帝兹 Audeze Maxwell 2 耳机 3329 4B28 4B29 4BA8 4BA9"
  },
  "corsair-hs80-max": {
    "id": "corsair-hs80-max",
    "label": "海盗船 Corsair HS80 Max Wireless 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "0A97",
        "wired_pid": ""
      }
    ],
    "products": [
      "hs80 max"
    ],
    "keywords": "Corsair HS80 Max Wireless"
  },
  "corsair-hs80-rgb-usb": {
    "id": "corsair-hs80-rgb-usb",
    "label": "海盗船 Corsair HS80 RGB USB 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "0A69",
        "wired_pid": ""
      }
    ],
    "products": [
      "hs80 rgb usb"
    ],
    "keywords": "Corsair HS80 RGB USB"
  },
  "corsair-hs80-rgb-wireless": {
    "id": "corsair-hs80-rgb-wireless",
    "label": "海盗船 Corsair HS80 RGB Wireless 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "0A6B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A73",
        "wired_pid": ""
      }
    ],
    "products": [
      "hs80 rgb wireless"
    ],
    "keywords": "Corsair HS80 RGB Wireless 0A6B 0A73"
  },
  "corsair-virtuoso-rgb-wireless": {
    "id": "corsair-virtuoso-rgb-wireless",
    "label": "海盗船 Corsair Virtuoso RGB Wireless 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "0A42",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A41",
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
      }
    ],
    "products": [
      "virtuoso"
    ],
    "keywords": "Corsair Virtuoso RGB Wireless XT SE"
  },
  "corsair-virtuoso-max": {
    "id": "corsair-virtuoso-max",
    "label": "海盗船 Corsair Virtuoso Max 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2A02",
        "wired_pid": ""
      }
    ],
    "products": [
      "virtuoso max"
    ],
    "keywords": "Corsair Virtuoso Max"
  },
  "corsair-virtuoso-se": {
    "id": "corsair-virtuoso-se",
    "label": "海盗船 Corsair Virtuoso RGB Wireless SE 耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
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
        "pid": "0A3F",
        "wired_pid": ""
      }
    ],
    "products": [
      "virtuoso se"
    ],
    "keywords": "海盗船 Corsair Virtuoso RGB Wireless SE 耳机 海盗船 Corsair"
  },
  "corsair-virtuoso-xt": {
    "id": "corsair-virtuoso-xt",
    "label": "海盗船 Corsair Virtuoso RGB Wireless XT 耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "0A64",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "0A62",
        "wired_pid": ""
      }
    ],
    "products": [
      "virtuoso xt"
    ],
    "keywords": "海盗船 Corsair Virtuoso RGB Wireless XT 耳机 海盗船 Corsair"
  },
  "corsair-void-v2-wireless": {
    "id": "corsair-void-v2-wireless",
    "label": "海盗船 Corsair Void v2 Wireless 耳机",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2A08",
        "wired_pid": "2A09"
      }
    ],
    "products": [
      "void v2",
      "void wireless v2"
    ],
    "keywords": "Corsair Void v2 Wireless 2A08 2A09"
  },
  "corsair-bragi": {
    "id": "corsair-bragi",
    "label": "海盗船 Corsair Bragi 通用无线设备",
    "vendor": "海盗船 Corsair",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "",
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
    "products": [],
    "keywords": "Corsair 海盗船 Bragi 通用 无线设备 2A03 2A05 2A0C 2A0F 2A12",
    "icon": "mouse"
  },
  "corsair-void-elite": {
    "id": "corsair-void-elite",
    "label": "海盗船 Corsair Void Elite Wireless 耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-void-legacy",
    "known_ids": [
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
        "pid": "0A55",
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
      },
      {
        "vid": "1B1C",
        "pid": "1B1C",
        "wired_pid": ""
      }
    ],
    "products": [
      "void elite"
    ],
    "keywords": "海盗船 Corsair Void Elite Wireless 耳机 海盗船 Corsair"
  },
  "corsair-void": {
    "id": "corsair-void",
    "label": "海盗船 Corsair Void 无线耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-void-legacy",
    "known_ids": [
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
        "pid": "0A55",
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
      },
      {
        "vid": "1B1C",
        "pid": "1B1C",
        "wired_pid": ""
      }
    ],
    "products": [
      "void"
    ],
    "keywords": "海盗船 Corsair Void 无线耳机 海盗船 Corsair"
  },
  "corsair-void-pro": {
    "id": "corsair-void-pro",
    "label": "海盗船 Corsair Void Pro 无线耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-void-legacy",
    "known_ids": [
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
        "pid": "0A55",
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
      },
      {
        "vid": "1B1C",
        "pid": "1B1C",
        "wired_pid": ""
      }
    ],
    "products": [
      "void pro"
    ],
    "keywords": "海盗船 Corsair Void Pro 无线耳机 海盗船 Corsair"
  },
  "corsair-hs70": {
    "id": "corsair-hs70",
    "label": "海盗船 Corsair HS70 无线耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "corsair-void-legacy",
    "known_ids": [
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
        "pid": "0A55",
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
      },
      {
        "vid": "1B1C",
        "pid": "1B1C",
        "wired_pid": ""
      }
    ],
    "products": [
      "hs70"
    ],
    "keywords": "海盗船 Corsair HS70 无线耳机 海盗船 Corsair"
  },
  "rog-cetra-open": {
    "id": "rog-cetra-open",
    "label": "华硕 ROG Cetra 降临 Open Wireless 耳机",
    "vendor": "华硕 ROG",
    "profile": "asus-rog-cetra",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1CAC",
        "wired_pid": ""
      }
    ],
    "products": [
      "cetra open"
    ],
    "keywords": "华硕 ROG Cetra 降临 Open Wireless 耳机 降临 OWS Open Wireless 开放式 0B05 1CAC"
  },
  "asus-rog-cetra": {
    "id": "asus-rog-cetra",
    "label": "华硕 ROG Cetra 降临 SpeedNova 耳机",
    "vendor": "华硕 ROG",
    "profile": "asus-rog-cetra",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AD3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Cetra 降临 SpeedNova 耳机 降临 TWS SpeedNova 真无线 0B05 1AD3"
  },
  "hyperx-instant-pair": {
    "id": "hyperx-instant-pair",
    "label": "极度未知 HyperX Instant Pair 接收器（Cloud III S / Cloud Flight 2）",
    "vendor": "极度未知 HyperX",
    "profile": "hyperx-cloud-iii-s-02cc",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "01BF",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "01C5",
        "wired_pid": ""
      }
    ],
    "products": [
      "cloud iii",
      "cloud flight"
    ],
    "keywords": "HyperX Instant Pair 01BF 01C5"
  },
  "hyperx-cloud-mix-2": {
    "id": "hyperx-cloud-mix-2",
    "label": "极度未知 HyperX Cloud MIX 2 耳机",
    "vendor": "极度未知 HyperX",
    "profile": "hyperx-cloud-iii-s-02cc",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0FAE",
        "wired_pid": ""
      }
    ],
    "products": [
      "cloud mix"
    ],
    "keywords": "HyperX Cloud MIX 2"
  },
  "hyperx-cloud-iii-s": {
    "id": "hyperx-cloud-iii-s",
    "label": "极度未知 HyperX Cloud III S 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-iii-s-02cc",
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
      }
    ],
    "products": [
      "cloud iii s"
    ],
    "keywords": "极度未知 HyperX Cloud III S 耳机 极度未知 HyperX"
  },
  "hyperx-cloud-stinger-3": {
    "id": "hyperx-cloud-stinger-3",
    "label": "极度未知 HyperX Cloud Stinger 3 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-iii-s-02cc",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "03C6",
        "wired_pid": ""
      }
    ],
    "products": [
      "stinger 3"
    ],
    "keywords": "极度未知 HyperX Cloud Stinger 3 耳机 极度未知 HyperX"
  },
  "hyperx-haste2-core": {
    "id": "hyperx-haste2-core",
    "label": "极度未知 HyperX Pulsefire Haste 2 Core Wireless 鼠标",
    "vendor": "极度未知 HyperX",
    "profile": "hyperx-pulsefire-haste2",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0AB5",
        "wired_pid": ""
      }
    ],
    "products": [
      "haste 2 core"
    ],
    "keywords": "HyperX Pulsefire Haste 2 Core Wireless"
  },
  "hyperx-pulsefire-haste2": {
    "id": "hyperx-pulsefire-haste2",
    "label": "极度未知 HyperX Pulsefire Haste 2 无线鼠标",
    "vendor": "极度未知 HyperX",
    "profile": "hyperx-pulsefire-haste2",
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
      }
    ],
    "products": [],
    "keywords": "HyperX Pulsefire Haste 2 无线鼠标"
  },
  "jabra-link-380": {
    "id": "jabra-link-380",
    "label": "捷波朗 Jabra Link 380 / Evolve2 65 耳机",
    "vendor": "捷波朗 Jabra",
    "profile": "jabra-link-390",
    "known_ids": [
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
    "products": [
      "evolve2",
      "link 380"
    ],
    "keywords": "Jabra Link 380 Evolve2 65"
  },
  "razer-blackshark-v2-pro-2020": {
    "id": "razer-blackshark-v2-pro-2020",
    "label": "雷蛇 Razer BlackShark V2 Pro (2020) 耳机",
    "vendor": "雷蛇 Razer",
    "profile": "razer-avnera-headset",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0528",
        "wired_pid": ""
      }
    ],
    "products": [
      "blackshark"
    ],
    "keywords": "雷蛇 Razer BlackShark V2 Pro (2020) 耳机 黑鲨 1532 0528"
  },
  "razer-barracuda-pro": {
    "id": "razer-barracuda-pro",
    "label": "雷蛇 Razer Barracuda Pro 耳机",
    "vendor": "雷蛇 Razer",
    "profile": "razer-barracuda-2-4",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "053A",
        "wired_pid": ""
      }
    ],
    "products": [
      "barracuda pro"
    ],
    "keywords": "雷蛇 Razer Barracuda Pro 耳机 梭鱼 1532 053A"
  },
  "razer-barracuda-x-2022": {
    "id": "razer-barracuda-x-2022",
    "label": "雷蛇 Razer Barracuda X (2022) 耳机（0552）",
    "vendor": "雷蛇 Razer",
    "profile": "razer-barracuda-x-2022-ys",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0552",
        "wired_pid": ""
      }
    ],
    "products": [
      "barracuda x"
    ],
    "keywords": "雷蛇 Razer Barracuda X (2022) 耳机（0552） 梭鱼 1532 0552"
  },
  "razer-headset-64b": {
    "id": "razer-headset-64b",
    "label": "雷蛇 Razer BlackShark V2 Pro 2023 耳机",
    "vendor": "雷蛇 Razer",
    "profile": "razer-headset-64b",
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
      }
    ],
    "products": [],
    "keywords": "雷蛇 Razer BlackShark V2 Pro 2023 耳机 黑鲨 1532 0555 0556 0557"
  },
  "razer-diamondback-chroma": {
    "id": "razer-diamondback-chroma",
    "label": "雷蛇 Razer Diamondback Chroma 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "004C",
        "wired_pid": ""
      }
    ],
    "products": [
      "diamondback"
    ],
    "keywords": "雷蛇 Razer Diamondback Chroma 鼠标 响尾蛇 1532 004C"
  },
  "razer-atheris": {
    "id": "razer-atheris",
    "label": "雷蛇 Razer Atheris 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0062",
        "wired_pid": ""
      }
    ],
    "products": [
      "atheris"
    ],
    "keywords": "Razer Atheris"
  },
  "razer-pro-click": {
    "id": "razer-pro-click",
    "label": "雷蛇 Razer Pro Click 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0077",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0080",
        "wired_pid": ""
      }
    ],
    "products": [
      "pro click"
    ],
    "keywords": "Razer Pro Click"
  },
  "razer-deathadder-v2-x": {
    "id": "razer-deathadder-v2-x",
    "label": "雷蛇 Razer DeathAdder V2 X HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "009C",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009D",
        "wired_pid": ""
      }
    ],
    "products": [
      "deathadder v2 x"
    ],
    "keywords": "雷蛇 Razer DeathAdder V2 X HyperSpeed 鼠标 炼狱蝰蛇 1532 009C"
  },
  "razer-cobra-pro": {
    "id": "razer-cobra-pro",
    "label": "雷蛇 Razer Cobra Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00AF",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B0",
        "wired_pid": ""
      }
    ],
    "products": [
      "cobra pro"
    ],
    "keywords": "雷蛇 Razer Cobra Pro 鼠标 眼镜蛇 1532 00AF 00B0"
  },
  "razer-deathadder-v3-hyperspeed": {
    "id": "razer-deathadder-v3-hyperspeed",
    "label": "雷蛇 Razer DeathAdder V3 HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00C4",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C5",
        "wired_pid": ""
      }
    ],
    "products": [
      "deathadder v3"
    ],
    "keywords": "雷蛇 Razer DeathAdder V3 HyperSpeed 鼠标 炼狱蝰蛇 1532 00C4 00C5"
  },
  "razer-barracuda-x-chroma": {
    "id": "razer-barracuda-x-chroma",
    "label": "雷蛇 Razer Barracuda X Chroma 耳机",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0574",
        "wired_pid": ""
      }
    ],
    "products": [
      "barracuda x chroma"
    ],
    "keywords": "雷蛇 Razer Barracuda X Chroma 耳机 梭鱼 1532 0574"
  },
  "mchose-g3-v2": {
    "id": "mchose-g3-v2",
    "label": "迈从 MCHOSE G3 V2 鼠标",
    "vendor": "迈从 MCHOSE",
    "profile": "mchose-gmouse",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4245",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "418C",
        "wired_pid": ""
      }
    ],
    "products": [
      "g3 v2"
    ],
    "keywords": "MCHOSE G3 V2 Pro Gmouse",
    "icon": "mouse"
  },
  "mchose-g3-a": {
    "id": "mchose-g3-a",
    "label": "迈从 MCHOSE G3 A 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-gmouse",
    "known_ids": [
      {
        "vid": "A8A5",
        "pid": "2255",
        "wired_pid": ""
      }
    ],
    "products": [
      "g3 a"
    ],
    "keywords": "迈从 MCHOSE G3 A 鼠标 迈从 MCHOSE"
  },
  "mchose-g3-v2-pro": {
    "id": "mchose-g3-v2-pro",
    "label": "迈从 MCHOSE G3 V2 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-gmouse",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4245",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "4042",
        "wired_pid": ""
      }
    ],
    "products": [
      "g3 v2 pro"
    ],
    "keywords": "迈从 MCHOSE G3 V2 Pro 鼠标 迈从 MCHOSE"
  },
  "mchose-a7e": {
    "label": "迈从 MCHOSE A7e 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-g7",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4012",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7e 鼠标 3837 4012",
    "id": "mchose-a7e"
  },
  "mchose-a7e-pro": {
    "label": "迈从 MCHOSE A7e Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-g7",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4013",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7e Pro 鼠标 3837 4013",
    "id": "mchose-a7e-pro"
  },
  "mchose-g7": {
    "label": "迈从 MCHOSE G7 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-g7",
    "known_ids": [
      {
        "vid": "A8A5",
        "pid": "2255",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE G7 鼠标 A8A5 2255",
    "id": "mchose-g7"
  },
  "mchose-v9-turbo-2": {
    "id": "mchose-v9-turbo-2",
    "label": "迈从 MCHOSE V9 Turbo 耳机（3837:6009）",
    "vendor": "迈从 MCHOSE",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "6009",
        "wired_pid": ""
      }
    ],
    "products": [
      "v9 turbo"
    ],
    "keywords": "迈从 MCHOSE V9 Turbo 耳机（3837:6009） 3837 6009"
  },
  "hecate-g3-max": {
    "id": "hecate-g3-max",
    "label": "漫步者 HECATE G3 MAX 无线耳机",
    "vendor": "漫步者 HECATE",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A226",
        "wired_pid": ""
      }
    ],
    "products": [
      "g3 max"
    ],
    "keywords": "HECATE G3 MAX Wireless"
  },
  "hecate-g4-max": {
    "id": "hecate-g4-max",
    "label": "漫步者 HECATE G4 MAX 底座版耳机",
    "vendor": "漫步者 HECATE",
    "profile": "hecate-g5-max",
    "known_ids": [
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
        "pid": "A22D",
        "wired_pid": ""
      }
    ],
    "products": [
      "g4 max"
    ],
    "keywords": "HECATE G4 MAX"
  },
  "hecate-gx03-ultra": {
    "id": "hecate-gx03-ultra",
    "label": "漫步者 HECATE GX03 ULTRA 真无线耳机",
    "vendor": "漫步者 HECATE",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A217",
        "wired_pid": ""
      }
    ],
    "products": [
      "gx03"
    ],
    "keywords": "HECATE GX03 ULTRA TWS"
  },
  "hecate-g5-max": {
    "id": "hecate-g5-max",
    "label": "漫步者 HECATE G5 Max 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A00B",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A211",
        "wired_pid": ""
      }
    ],
    "products": [
      "g5 max"
    ],
    "keywords": "漫步者 HECATE G5 Max 耳机 漫步者 HECATE"
  },
  "hecate-g5-max-dock": {
    "id": "hecate-g5-max-dock",
    "label": "漫步者 HECATE G5 Max 底座版耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A228",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A229",
        "wired_pid": ""
      }
    ],
    "products": [
      "g5 max dock"
    ],
    "keywords": "漫步者 HECATE G5 Max 底座版耳机 漫步者 HECATE"
  },
  "hecate-g5-max-v2": {
    "id": "hecate-g5-max-v2",
    "label": "漫步者 HECATE G5 Max V2 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A23F",
        "wired_pid": ""
      },
      {
        "vid": "35BB",
        "pid": "A23E",
        "wired_pid": ""
      }
    ],
    "products": [
      "g5 max v2"
    ],
    "keywords": "漫步者 HECATE G5 Max V2 耳机 漫步者 HECATE"
  },
  "steelseries-nova-pro-wireless-base": {
    "id": "steelseries-nova-pro-wireless-base",
    "label": "赛睿 SteelSeries Arctis Nova Pro Wireless 无线基座",
    "vendor": "赛睿 SteelSeries",
    "profile": "steelseries-nova-pro",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "225D",
        "wired_pid": ""
      }
    ],
    "products": [
      "nova pro"
    ],
    "keywords": "SteelSeries Nova Pro Wireless 225D"
  },
  "steelseries-nova-pro": {
    "id": "steelseries-nova-pro",
    "label": "赛睿 SteelSeries Arctis Nova Pro Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "profile": "steelseries-nova-pro",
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
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova Pro Wireless 耳机"
  },
  "steelseries-nova7-wow": {
    "id": "steelseries-nova7-wow",
    "label": "赛睿 SteelSeries Arctis Nova 7 WoW Edition 耳机",
    "vendor": "赛睿 SteelSeries",
    "profile": "steelseries-arctis-nova7",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "22AB",
        "wired_pid": ""
      }
    ],
    "products": [
      "nova 7"
    ],
    "keywords": "SteelSeries Nova 7 WoW"
  },
  "steelseries-arctis-nova7": {
    "id": "steelseries-arctis-nova7",
    "label": "赛睿 SteelSeries Arctis Nova 7 耳机",
    "vendor": "赛睿 SteelSeries",
    "profile": "steelseries-arctis-nova7",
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
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova 7 7X 7P 耳机"
  },
  "dark-project-hs5-v2": {
    "id": "dark-project-hs5-v2",
    "label": "Dark Project HS5 V2 耳机",
    "vendor": "Dark Project",
    "profile": "atk-n9v2-ultimate",
    "known_ids": [
      {
        "vid": "10D6",
        "pid": "B011",
        "wired_pid": ""
      }
    ],
    "products": [
      "hs5"
    ],
    "keywords": "Dark Project HS5 V2 10D6:B011"
  },
  "atk-n9v2-ultimate": {
    "id": "atk-n9v2-ultimate",
    "label": "艾泰克 ATK N9V2 ULTIMATE 耳机",
    "vendor": "艾泰克 ATK",
    "icon": "headset",
    "link": "2.4G",
    "profile": "atk-n9v2-ultimate",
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
      }
    ],
    "products": [],
    "keywords": "N9 V2 ULTIMATE 海王星 耳机 ATK N9V2 373B 1261 1262"
  },
  "atk-n9v2-ultra": {
    "id": "atk-n9v2-ultra",
    "label": "艾泰克 ATK N9 V2 ULTRA 耳机",
    "vendor": "艾泰克 ATK",
    "icon": "headset",
    "link": "2.4G",
    "profile": "atk-n9v2-ultimate",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12D6",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "12D5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "N9 V2 ULTRA 耳机 ATK N9V2 373B 12D5 12D6"
  },
  "jbl-quantum-600": {
    "id": "jbl-quantum-600",
    "label": "JBL Quantum 600 耳机",
    "vendor": "JBL",
    "profile": "jbl-quantum-hidv1",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "203C",
        "wired_pid": ""
      }
    ],
    "products": [
      "quantum 600"
    ],
    "keywords": "JBL Quantum 600"
  },
  "xiberia-t7-gt": {
    "id": "xiberia-t7-gt",
    "label": "西伯利亚 XIBERIA T7 GT 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F008",
        "wired_pid": ""
      }
    ],
    "products": [
      "t7"
    ],
    "keywords": "XIBERIA T7 T7 GT F008",
    "icon": "headset"
  },
  "xiberia-t7": {
    "id": "xiberia-t7",
    "label": "西伯利亚 XIBERIA T7 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F008",
        "wired_pid": ""
      }
    ],
    "products": [
      "t7",
      "t7 gt"
    ],
    "keywords": "XIBERIA T7 耳机 西伯利亚 GT",
    "icon": "headset"
  },
  "betop-zeus-2": {
    "id": "betop-zeus-2",
    "label": "北通 BETOP 宙斯 2 手柄",
    "vendor": "北通 BETOP",
    "profile": "betop-t9-passive",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5075",
        "wired_pid": ""
      }
    ],
    "products": [
      "zeus",
      "宙斯"
    ],
    "keywords": "BETOP 宙斯 2 5075"
  },
  "betop-t9-passive": {
    "id": "betop-t9-passive",
    "label": "北通 BETOP T9 手柄",
    "vendor": "北通 BETOP",
    "profile": "betop-t9-passive",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5073",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "北通 BETOP T9 手柄 接收器"
  },
  "betop-kp40a": {
    "id": "betop-kp40a",
    "label": "北通 BETOP 鲲鹏 40 KP40A 手柄",
    "vendor": "北通 BETOP",
    "profile": "beitong-kp40d",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5127",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp40a"
    ],
    "keywords": "BETOP KP40A 5127"
  },
  "betop-kp20": {
    "id": "betop-kp20",
    "label": "北通 BETOP 鲲鹏 20 KP20 手柄",
    "vendor": "北通 BETOP",
    "profile": "beitong-kp40d",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5128",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp20"
    ],
    "keywords": "BETOP KP20 5128"
  },
  "beitong-kp40d": {
    "id": "beitong-kp40d",
    "label": "北通 BETOP KP40D 手柄",
    "vendor": "北通 BETOP",
    "profile": "beitong-kp40d",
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
      }
    ],
    "products": [],
    "keywords": "北通 BETOP KP40D 手柄 接收器 2.4G"
  },
  "flydigi-vader2": {
    "id": "flydigi-vader2",
    "label": "飞智 Flydigi 黑武士 2 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-vader4",
    "known_ids": [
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
    "products": [
      "vader 2"
    ],
    "keywords": "飞智 Flydigi 黑武士 2 手柄 飞智 Flydigi"
  },
  "flydigi-vader3": {
    "id": "flydigi-vader3",
    "label": "飞智 Flydigi 黑武士 3 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-vader4",
    "known_ids": [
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
    "products": [
      "vader 3"
    ],
    "keywords": "飞智 Flydigi 黑武士 3 手柄 飞智 Flydigi"
  },
  "flydigi-apex3": {
    "id": "flydigi-apex3",
    "label": "飞智 Flydigi 八爪鱼 3 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-vader4",
    "known_ids": [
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
    "products": [
      "apex 3"
    ],
    "keywords": "飞智 Flydigi 八爪鱼 3 手柄 飞智 Flydigi"
  },
  "flydigi-apex4": {
    "id": "flydigi-apex4",
    "label": "飞智 Flydigi 八爪鱼 4 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-vader4",
    "known_ids": [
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
    "products": [
      "apex 4"
    ],
    "keywords": "飞智 Flydigi 八爪鱼 4 手柄 飞智 Flydigi"
  },
  "flydigi-direwolf2": {
    "id": "flydigi-direwolf2",
    "label": "飞智 Flydigi 冰原狼 2 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-vader4",
    "known_ids": [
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
    "products": [
      "direwolf 2"
    ],
    "keywords": "飞智 Flydigi 冰原狼 2 手柄 飞智 Flydigi"
  },
  "flydigi-vader4": {
    "id": "flydigi-vader4",
    "label": "飞智 Flydigi Vader 4 Pro 手柄",
    "vendor": "飞智 Flydigi",
    "profile": "flydigi-vader4",
    "known_ids": [
      {
        "vid": "04B4",
        "pid": "2412",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞智 Flydigi Vader 4 Pro 手柄 Vader 4 Pro 黑武士 4 Pro 04B4 2412"
  },
  "gamesir-cyclone-2": {
    "id": "gamesir-cyclone-2",
    "label": "盖世小鸡 GameSir 旋风 2 Cyclone 2 手柄",
    "vendor": "盖世小鸡 GameSir",
    "profile": "gamesir-g7-pro",
    "known_ids": [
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
      },
      {
        "vid": "3537",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [
      "cyclone 2",
      "旋风"
    ],
    "keywords": "GameSir Cyclone 2 旋风 2 101D 102A 1053"
  },
  "gamesir-g7-pro": {
    "id": "gamesir-g7-pro",
    "label": "盖世小鸡 GameSir G7 Pro 手柄",
    "vendor": "盖世小鸡 GameSir",
    "profile": "gamesir-g7-pro",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "10B9",
        "wired_pid": ""
      }
    ],
    "products": [
      "g7 pro"
    ],
    "keywords": "盖世小鸡 GameSir G7 Pro 手柄 3537 10B9",
    "icon": "gamepad"
  },
  "gamesir-g7-pro-6701": {
    "id": "gamesir-g7-pro-6701",
    "label": "盖世小鸡 GameSir G7 Pro 手柄（6701 / 0F 0B 查询）",
    "vendor": "盖世小鸡 GameSir",
    "profile": "gamesir-report12-0b",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "6701",
        "wired_pid": ""
      }
    ],
    "products": [
      "g7 pro"
    ],
    "keywords": "盖世小鸡 GameSir G7 Pro 手柄（6701 / 0F 0B 查询） 3537 6701"
  },
  "hecate-g3m-pro": {
    "id": "hecate-g3m-pro",
    "label": "漫步者 HECATE G3M PRO 鼠标（706B）",
    "vendor": "漫步者 HECATE",
    "profile": "hecate-g3m",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "706B",
        "wired_pid": ""
      }
    ],
    "products": [
      "g3m"
    ],
    "keywords": "漫步者 HECATE G3M PRO 鼠标（706B） 320F 706B"
  },
  "hecate-g3m": {
    "id": "hecate-g3m",
    "label": "漫步者 HECATE G3M PRO 鼠标（706E）",
    "vendor": "漫步者 HECATE",
    "profile": "hecate-g3m",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "706E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G3M PRO 鼠标（706E） 320F 706E"
  },
  "nintendo-joycon-l": {
    "id": "nintendo-joycon-l",
    "label": "任天堂 Nintendo Joy-Con (L) 手柄",
    "vendor": "任天堂 Nintendo",
    "profile": "nintendo-switch-pro-passive",
    "known_ids": [
      {
        "vid": "057E",
        "pid": "2006",
        "wired_pid": ""
      }
    ],
    "products": [
      "joy-con"
    ],
    "keywords": "Nintendo Joy-Con L 2006"
  },
  "nintendo-joycon-r": {
    "id": "nintendo-joycon-r",
    "label": "任天堂 Nintendo Joy-Con (R) 手柄",
    "vendor": "任天堂 Nintendo",
    "profile": "nintendo-switch-pro-passive",
    "known_ids": [
      {
        "vid": "057E",
        "pid": "2007",
        "wired_pid": ""
      }
    ],
    "products": [
      "joy-con"
    ],
    "keywords": "Nintendo Joy-Con R 2007"
  },
  "nintendo-switch-pro-passive": {
    "id": "nintendo-switch-pro-passive",
    "label": "任天堂 Nintendo Switch Pro 手柄",
    "vendor": "任天堂 Nintendo",
    "profile": "nintendo-switch-pro-passive",
    "known_ids": [
      {
        "vid": "057E",
        "pid": "2009",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Nintendo 任天堂 Switch Pro 手柄 无线"
  },
  "atk-v100": {
    "id": "atk-v100",
    "label": "艾泰克 ATK V100 键盘",
    "vendor": "艾泰克 ATK",
    "profile": "atk-z87-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "305F",
        "wired_pid": ""
      }
    ],
    "products": [
      "v100"
    ],
    "keywords": "ATK V100 keyboard 305F"
  },
  "atk-z87-keyboard": {
    "id": "atk-z87-keyboard",
    "label": "艾泰克 ATK Z87 系列键盘",
    "vendor": "艾泰克 ATK",
    "profile": "atk-z87-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1012",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ATK Z87 系列键盘"
  },
  "eightbitdo-ultimate-24g": {
    "id": "eightbitdo-ultimate-24g",
    "label": "八位堂 8BitDo Ultimate 2.4G 手柄",
    "vendor": "八位堂 8BitDo",
    "profile": "eightbitdo-passive",
    "known_ids": [
      {
        "vid": "2DC8",
        "pid": "3106",
        "wired_pid": ""
      }
    ],
    "products": [
      "ultimate"
    ],
    "keywords": "8BitDo Ultimate 2DC8:3106"
  },
  "eightbitdo-passive": {
    "id": "eightbitdo-passive",
    "label": "八位堂 8BitDo 手柄",
    "vendor": "八位堂 8BitDo",
    "profile": "eightbitdo-passive",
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
    ],
    "products": [],
    "keywords": "8BitDo 八位堂 SF30 SN30 Pro Ultimate 手柄"
  },
  "rk-m3-mouse": {
    "id": "rk-m3-mouse",
    "label": "Royal Kludge RK M3 鼠标",
    "vendor": "Royal Kludge",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "1019",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "102A",
        "wired_pid": ""
      }
    ],
    "products": [
      "rk m3",
      "m3"
    ],
    "keywords": "RK M3 1019 102A"
  },
  "l9-x1-mouse": {
    "id": "l9-x1-mouse",
    "label": "L9 X1 鼠标",
    "vendor": "其他",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "101F",
        "wired_pid": ""
      }
    ],
    "products": [
      "l9 x1"
    ],
    "keywords": "L9 X1 101F"
  },
  "eweadn-s9pro": {
    "id": "eweadn-s9pro",
    "label": "前行者 EWEADN S9 PRO 8K 鼠标",
    "vendor": "前行者 EWEADN",
    "profile": "eweadn-s9pro",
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
      }
    ],
    "products": [],
    "keywords": "前行者 EWEADN S9 PRO 8K"
  },
  "lamzu-paro-aurora": {
    "id": "lamzu-paro-aurora",
    "label": "兰族 LAMZU Paro Aurora 鼠标",
    "vendor": "兰族 LAMZU",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [
      "paro",
      "aurora"
    ],
    "keywords": "LAMZU Paro Aurora 37B0"
  },
  "vancer-akitsu-medium": {
    "id": "vancer-akitsu-medium",
    "label": "Vancer Akitsu Medium 鼠标",
    "vendor": "Vancer",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "373E",
        "pid": "0066",
        "wired_pid": ""
      },
      {
        "vid": "373E",
        "pid": "0067",
        "wired_pid": ""
      }
    ],
    "products": [
      "akitsu"
    ],
    "keywords": "Vancer Akitsu Medium 373E"
  },
  "lamzu-maya-x": {
    "id": "lamzu-maya-x",
    "label": "兰族 LAMZU Maya X 鼠标（37B0 / 373E）",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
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
      }
    ],
    "products": [
      "maya x"
    ],
    "keywords": "兰族 LAMZU Maya X 鼠标（37B0 / 373E） 373E 001C 001D 001E 37B0 003A 003B 0044"
  },
  "lamzu-maya-x-v2": {
    "id": "lamzu-maya-x-v2",
    "label": "兰族 LAMZU Maya X V2 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "373E",
        "pid": "0016",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001F",
        "wired_pid": ""
      }
    ],
    "products": [
      "maya x v2"
    ],
    "keywords": "兰族 LAMZU Maya X V2 鼠标 兰族 LAMZU"
  },
  "thunderobot-ml903-mini": {
    "id": "thunderobot-ml903-mini",
    "label": "雷神 THUNDEROBOT ML903 mini 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0114",
        "wired_pid": ""
      }
    ],
    "products": [
      "ml903 mini"
    ],
    "keywords": "雷神 THUNDEROBOT ML903 mini 鼠标 雷神 THUNDEROBOT"
  },
  "thunderobot-ml903-s": {
    "id": "thunderobot-ml903-s",
    "label": "雷神 THUNDEROBOT ML903 S 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0134",
        "wired_pid": ""
      }
    ],
    "products": [
      "ml903 s"
    ],
    "keywords": "雷神 THUNDEROBOT ML903 S 鼠标 雷神 THUNDEROBOT"
  },
  "thunderobot-ml903": {
    "id": "thunderobot-ml903",
    "label": "雷神 THUNDEROBOT ML903 星闪 NearLink 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0234",
        "wired_pid": ""
      },
      {
        "vid": "369B",
        "pid": "0024",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT ML903 星闪 NearLink 鼠标 NearLink Se 星闪 369B 0234 0024"
  },
  "g-wolves-warg-8k": {
    "id": "g-wolves-warg-8k",
    "label": "游狼 G-Wolves WARG 8K 鼠标",
    "vendor": "游狼 G-Wolves",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "4219",
        "wired_pid": ""
      }
    ],
    "products": [
      "warg"
    ],
    "keywords": "G-Wolves WARG 8K 4219"
  },
  "phantom-pro": {
    "id": "phantom-pro",
    "label": "Phantom PRO 无线鼠标",
    "vendor": "其他",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5CA",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5CC",
        "wired_pid": ""
      }
    ],
    "products": [
      "phantom pro"
    ],
    "keywords": "Phantom PRO F5CA F5CC"
  },
  "zowie-ec2-dw": {
    "id": "zowie-ec2-dw",
    "label": "卓威 ZOWIE EC2-DW 鼠标",
    "vendor": "卓威 ZOWIE",
    "profile": "zowie-dw",
    "known_ids": [
      {
        "vid": "04A5",
        "pid": "800D",
        "wired_pid": ""
      }
    ],
    "products": [
      "ec2"
    ],
    "keywords": "ZOWIE EC2-DW 800D"
  },
  "zowie-dw": {
    "id": "zowie-dw",
    "label": "卓威 ZOWIE DW 无线鼠标",
    "vendor": "卓威 ZOWIE",
    "profile": "zowie-dw",
    "known_ids": [
      {
        "vid": "04A5",
        "pid": "800A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ZOWIE U2-DW S2-DW 鼠标"
  },
  "langtu-sxs-w910": {
    "id": "langtu-sxs-w910",
    "label": "狼途 Langtu SXS-W910 鼠标",
    "vendor": "狼途 Langtu",
    "profile": "langtu-m8led",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "4101",
        "wired_pid": ""
      }
    ],
    "products": [
      "sxs",
      "w910"
    ],
    "keywords": "Langtu SXS-W910 4101"
  },
  "langtu-m8led": {
    "id": "langtu-m8led",
    "label": "狼途 Langtu M8LED PRO 鼠标",
    "vendor": "狼途 Langtu",
    "profile": "langtu-m8led",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "40C1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Langtu 狼途 M8LED PRO 鼠标"
  },
  "vgn-dragonfly-3-turbo": {
    "id": "vgn-dragonfly-3-turbo",
    "label": "VGN 蜻蜓 Dragonfly 3 Turbo 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A20",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1023",
        "wired_pid": ""
      }
    ],
    "products": [
      "dragonfly 3 turbo"
    ],
    "keywords": "VGN 蜻蜓 Dragonfly 3 Turbo 鼠标 VGN"
  },
  "vgn-dragonfly-3-turbo-plus": {
    "id": "vgn-dragonfly-3-turbo-plus",
    "label": "VGN 蜻蜓 Dragonfly 3 Turbo+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A21",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1024",
        "wired_pid": ""
      }
    ],
    "products": [
      "dragonfly 3 turbo+"
    ],
    "keywords": "VGN 蜻蜓 Dragonfly 3 Turbo+ 鼠标 VGN"
  },
  "vgn-dragonfly-f1-v5-turbo": {
    "id": "vgn-dragonfly-f1-v5-turbo",
    "label": "VGN 蜻蜓 F1 V5 Turbo 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A22",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1025",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 v5 turbo"
    ],
    "keywords": "VGN 蜻蜓 F1 V5 Turbo 鼠标 VGN"
  },
  "vgn-dragonfly-3-mini-turbo": {
    "id": "vgn-dragonfly-3-mini-turbo",
    "label": "VGN 蜻蜓 Dragonfly 3 MINI Turbo 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A35",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "103C",
        "wired_pid": ""
      }
    ],
    "products": [
      "mini turbo"
    ],
    "keywords": "VGN 蜻蜓 Dragonfly 3 MINI Turbo 鼠标 VGN"
  },
  "vgn-dragonfly-3-mini-turbo-plus": {
    "id": "vgn-dragonfly-3-mini-turbo-plus",
    "label": "VGN 蜻蜓 Dragonfly 3 MINI Turbo+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A36",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "103D",
        "wired_pid": ""
      }
    ],
    "products": [
      "mini turbo+"
    ],
    "keywords": "VGN 蜻蜓 Dragonfly 3 MINI Turbo+ 鼠标 VGN"
  },
  "vgn-dragonfly-f1-v5-air-turbo": {
    "id": "vgn-dragonfly-f1-v5-air-turbo",
    "label": "VGN 蜻蜓 F1 V5 Air Turbo 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A3B",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1042",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 v5 air turbo"
    ],
    "keywords": "VGN 蜻蜓 F1 V5 Air Turbo 鼠标 VGN"
  },
  "vgn-dragonfly-f1-v5-air-turbo-plus": {
    "id": "vgn-dragonfly-f1-v5-air-turbo-plus",
    "label": "VGN 蜻蜓 F1 V5 Air Turbo+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A3C",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1043",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 v5 air turbo+"
    ],
    "keywords": "VGN 蜻蜓 F1 V5 Air Turbo+ 鼠标 VGN"
  },
  "vgn-dragonfly-3-rt-plus": {
    "id": "vgn-dragonfly-3-rt-plus",
    "label": "VGN 蜻蜓 Dragonfly 3 RT+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-kc2",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A3E",
        "wired_pid": ""
      },
      {
        "vid": "391D",
        "pid": "1045",
        "wired_pid": ""
      }
    ],
    "products": [
      "3 rt+"
    ],
    "keywords": "VGN 蜻蜓 Dragonfly 3 RT+ 鼠标 VGN"
  },
  "vgn-f1-kc2": {
    "id": "vgn-f1-kc2",
    "label": "VGN 蜻蜓 F1 V5 Turbo+ 鼠标",
    "vendor": "VGN",
    "profile": "vgn-f1-kc2",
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
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 F1 V5 Turbo"
  },
  "razer-viper-v3-hyperspeed": {
    "id": "razer-viper-v3-hyperspeed",
    "label": "雷蛇 Razer Viper V3 HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00B8",
        "wired_pid": ""
      }
    ],
    "products": [
      "viper v3"
    ],
    "keywords": "Razer Viper V3 HyperSpeed 00B8"
  },
  "razer-deathadder-v4-pro": {
    "id": "razer-deathadder-v4-pro",
    "label": "雷蛇 Razer DeathAdder V4 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00BE",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00BF",
        "wired_pid": ""
      }
    ],
    "products": [
      "deathadder v4"
    ],
    "keywords": "雷蛇 Razer DeathAdder V4 Pro 鼠标 炼狱蝰蛇 1532 00BE 00BF"
  },
  "razer-basilisk-v3-35k": {
    "id": "razer-basilisk-v3-35k",
    "label": "雷蛇 Razer Basilisk V3 35K 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00CB",
        "wired_pid": ""
      }
    ],
    "products": [
      "basilisk v3 35k"
    ],
    "keywords": "雷蛇 Razer Basilisk V3 35K 鼠标 巴塞利斯蛇 1532 00CB"
  },
  "razer-basilisk-v3-pro-35k": {
    "id": "razer-basilisk-v3-pro-35k",
    "label": "雷蛇 Razer Basilisk V3 Pro 35K 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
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
      }
    ],
    "products": [
      "basilisk v3 pro 35k"
    ],
    "keywords": "雷蛇 Razer Basilisk V3 Pro 35K 鼠标 巴塞利斯蛇 1532 00CC 00CD 00D6 00D7"
  },
  "razer-basilisk-x-hyperspeed": {
    "id": "razer-basilisk-x-hyperspeed",
    "label": "雷蛇 Razer Basilisk X HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0083",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0082",
        "wired_pid": ""
      }
    ],
    "products": [
      "basilisk x"
    ],
    "keywords": "雷蛇 Razer Basilisk X HyperSpeed 鼠标 巴塞利斯蛇 1532 0083"
  },
  "razer-naga-pro": {
    "id": "razer-naga-pro",
    "label": "雷蛇 Razer Naga Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "008F",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0090",
        "wired_pid": ""
      }
    ],
    "products": [
      "naga pro"
    ],
    "keywords": "雷蛇 Razer Naga Pro 鼠标 那伽梵蛇 1532 008F 0090"
  },
  "razer-orochi-v2": {
    "id": "razer-orochi-v2",
    "label": "雷蛇 Razer Orochi V2 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0094",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0095",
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
    "products": [
      "orochi v2"
    ],
    "keywords": "雷蛇 Razer Orochi V2 鼠标 八岐大蛇 1532 0094 0095"
  },
  "razer-naga-v2-pro": {
    "id": "razer-naga-v2-pro",
    "label": "雷蛇 Razer Naga V2 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00A7",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00A8",
        "wired_pid": ""
      }
    ],
    "products": [
      "naga v2 pro"
    ],
    "keywords": "雷蛇 Razer Naga V2 Pro 鼠标 那伽梵蛇 1532 00A7 00A8"
  },
  "razer-naga-v2-hyperspeed": {
    "id": "razer-naga-v2-hyperspeed",
    "label": "雷蛇 Razer Naga V2 HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00B4",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00B5",
        "wired_pid": ""
      }
    ],
    "products": [
      "naga v2 hyperspeed"
    ],
    "keywords": "雷蛇 Razer Naga V2 HyperSpeed 鼠标 那伽梵蛇 1532 00B4"
  },
  "razer-basilisk-v3-x-hyperspeed": {
    "id": "razer-basilisk-v3-x-hyperspeed",
    "label": "雷蛇 Razer Basilisk V3 X HyperSpeed 鼠标",
    "vendor": "雷蛇 Razer",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00B9",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00BA",
        "wired_pid": ""
      }
    ],
    "products": [
      "basilisk v3 x"
    ],
    "keywords": "雷蛇 Razer Basilisk V3 X HyperSpeed 鼠标 巴塞利斯蛇 1532 00B9"
  },
  "wlmouse-huan": {
    "id": "wlmouse-huan",
    "label": "万灵竞记 WLmouse Huan 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A863",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A864",
        "wired_pid": ""
      }
    ],
    "products": [
      "huan"
    ],
    "keywords": "WLmouse Huan A863 A864"
  },
  "wlmouse-strider": {
    "id": "wlmouse-strider",
    "label": "万灵竞记 WLmouse Strider 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A872",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A873",
        "wired_pid": ""
      }
    ],
    "products": [
      "strider"
    ],
    "keywords": "WLmouse Strider A872 A873"
  },
  "wlmouse-ying": {
    "id": "wlmouse-ying",
    "label": "万灵竞记 WLmouse YING Magnesium 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A874",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A875",
        "wired_pid": ""
      }
    ],
    "products": [
      "ying"
    ],
    "keywords": "WLmouse YING A874 A875"
  },
  "wlmouse-sword-x": {
    "id": "wlmouse-sword-x",
    "label": "万灵竞记 WLmouse Sword X 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A878",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A879",
        "wired_pid": ""
      }
    ],
    "products": [
      "sword x"
    ],
    "keywords": "WLmouse Sword X A878 A879"
  },
  "wlmouse-1k-receiver": {
    "id": "wlmouse-1k-receiver",
    "label": "万灵竞记 WLmouse 1K 接收器",
    "vendor": "万灵竞记 WLmouse",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A882",
        "wired_pid": ""
      }
    ],
    "products": [
      "wlmouse"
    ],
    "keywords": "WLmouse 1K receiver A882"
  },
  "feature-0x83-generic": {
    "id": "feature-0x83-generic",
    "label": "0x83 特征报告通用帧（中颖 / 万灵 / 兰族 / 游狼 / 迈从贴牌）",
    "vendor": "0x83 通用",
    "profile": "feature-0x83-generic",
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
      }
    ],
    "products": [],
    "keywords": "0x83 通用 中颖 万灵 兰族 游狼 迈从 贴牌 鼠标"
  },
  "rog-strix-impact-ii-wireless": {
    "id": "rog-strix-impact-ii-wireless",
    "label": "华硕 ROG Strix Impact II Wireless 影刃 2 无线鼠标",
    "vendor": "华硕 ROG",
    "profile": "asus-rog-mouse-quarter",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1949",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1947",
        "wired_pid": ""
      }
    ],
    "products": [
      "impact ii"
    ],
    "keywords": "华硕 ROG Strix Impact II Wireless 影刃 2 无线鼠标 Impact II 影刃 2 无线 0B05 1949 1947"
  },
  "redragon-k1ng-m999": {
    "id": "redragon-k1ng-m999",
    "label": "红龙 Redragon K1NG M999 鼠标",
    "vendor": "红龙 Redragon",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "226F",
        "wired_pid": ""
      }
    ],
    "products": [
      "k1ng",
      "m999"
    ],
    "keywords": "红龙 Redragon K1NG M999 鼠标 King Ultra M999 无线鼠标 320F 226F",
    "icon": "mouse"
  },
  "kzzi-evision": {
    "id": "kzzi-evision",
    "label": "珂芝 KZZI EVision 键盘（22FB 等）",
    "vendor": "珂芝 KZZI",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22FB",
        "wired_pid": ""
      }
    ],
    "products": [
      "kzzi"
    ],
    "keywords": "KZZI EVision 320F:22FB 22FE"
  },
  "evision-keyboard": {
    "id": "evision-keyboard",
    "label": "Evision 方案 2.4G 键盘（WOB Rainy75 / Wave75 / 多彩 M618XSD 等）",
    "vendor": "Evision 方案",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision WOB Rainy75 Wave75 多彩 M618XSD 键盘"
  },
  "atk-phantom-8k-m1": {
    "id": "atk-phantom-8k-m1",
    "label": "艾泰克 ATK 烈空幻影 PHANTOM 8K / 8K M1 接收器",
    "vendor": "艾泰克 ATK",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12F5",
        "wired_pid": ""
      }
    ],
    "products": [
      "phantom"
    ],
    "keywords": "ATK PHANTOM 8K M1 dongle 12F5"
  },
  "akko-v9-dash-pro": {
    "id": "akko-v9-dash-pro",
    "label": "艾酷 Akko V9 Dash Pro 键盘",
    "vendor": "艾酷 Akko",
    "profile": "hecate-g3m",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "000C",
        "wired_pid": ""
      }
    ],
    "products": [
      "v9 dash",
      "dash pro"
    ],
    "keywords": "Akko V9 Dash Pro 38EE:000C"
  },
  "akko-dash-v9-ultra": {
    "id": "akko-dash-v9-ultra",
    "label": "艾酷 Akko Dash V9 Ultra 键盘",
    "vendor": "艾酷 Akko",
    "profile": "hecate-g3m",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "000F",
        "wired_pid": ""
      }
    ],
    "products": [
      "v9 ultra",
      "dash v9"
    ],
    "keywords": "Akko Dash V9 Ultra 38EE:000F"
  },
  "scyrox-f5f4": {
    "id": "scyrox-f5f4",
    "label": "赛洛斯 Scyrox V8 鼠标（F5F4 接收器）",
    "vendor": "赛洛斯 Scyrox",
    "profile": "scyrox-8k",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5F4",
        "wired_pid": ""
      }
    ],
    "products": [
      "scyrox"
    ],
    "keywords": "Scyrox V8 鼠标 F5F4"
  },
  "scyrox-8k": {
    "id": "scyrox-8k",
    "label": "赛洛斯 Scyrox V8 8K 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "profile": "scyrox-8k",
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
      }
    ],
    "products": [],
    "keywords": "Scyrox V8 8K 鼠标 F5F7 F5F6"
  },
  "hyperx-pulsefire-saga-pro": {
    "id": "hyperx-pulsefire-saga-pro",
    "label": "极度未知 HyperX Pulsefire Saga Pro 鼠标",
    "vendor": "极度未知 HyperX",
    "profile": "hyperx-pulsefire-haste2",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "06BF",
        "wired_pid": ""
      }
    ],
    "products": [
      "saga pro"
    ],
    "keywords": "HyperX Pulsefire Saga Pro 06BF"
  },
  "delux-m800-mini": {
    "id": "delux-m800-mini",
    "label": "多彩 DELUX M800 mini 鼠标",
    "vendor": "多彩 DELUX",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA2A",
        "wired_pid": ""
      }
    ],
    "products": [
      "m800 mini"
    ],
    "keywords": "Delux M800 mini 1D57:FA2A"
  },
  "delux-inphic-passive": {
    "id": "delux-inphic-passive",
    "label": "Xenta / 多彩 / 英菲克 2.4G 通用鼠标",
    "vendor": "多彩 / 英菲克",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [],
    "keywords": "Xenta DELUX Inphic Attack Shark 2.4G 通用鼠标",
    "icon": "mouse"
  },
  "inphic-in10r-max": {
    "id": "inphic-in10r-max",
    "label": "英菲克 Inphic IN10R MAX 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA65",
        "wired_pid": ""
      }
    ],
    "products": [
      "in10r max"
    ],
    "keywords": "英菲克 Inphic IN10R MAX 鼠标 英菲克 Inphic"
  },
  "inphic-in10-max": {
    "id": "inphic-in10-max",
    "label": "英菲克 Inphic IN10 MAX 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA65",
        "wired_pid": ""
      }
    ],
    "products": [
      "in10 max"
    ],
    "keywords": "英菲克 Inphic IN10 MAX 鼠标 英菲克 Inphic"
  },
  "inphic-in6-se": {
    "id": "inphic-in6-se",
    "label": "英菲克 Inphic IN6 SE 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "in6 se"
    ],
    "keywords": "英菲克 Inphic IN6 SE 鼠标 英菲克 Inphic"
  },
  "inphic-in9": {
    "label": "英菲克 Inphic IN9 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "inphic-in9",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "5B2F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "英菲克 Inphic IN9 鼠标 248A 5B2F",
    "id": "inphic-in9"
  },
  "inphic-in9-pro": {
    "id": "inphic-in9-pro",
    "label": "英菲克 Inphic IN9 Pro 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "in9 pro"
    ],
    "keywords": "英菲克 Inphic IN9 Pro 鼠标 英菲克 Inphic"
  },
  "attack-shark-x8-pro": {
    "id": "attack-shark-x8-pro",
    "label": "攻击鲨 Attack Shark X8 Pro 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA65",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "2126",
        "wired_pid": ""
      }
    ],
    "products": [
      "x8 pro"
    ],
    "keywords": "攻击鲨 Attack Shark X8 Pro 鼠标 Attack Shark"
  },
  "attack-shark-v6": {
    "id": "attack-shark-v6",
    "label": "攻击鲨 Attack Shark V6 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA60",
        "wired_pid": ""
      }
    ],
    "products": [
      "v6"
    ],
    "keywords": "攻击鲨 Attack Shark V6 鼠标 Attack Shark"
  },
  "attack-shark-x6": {
    "id": "attack-shark-x6",
    "label": "攻击鲨 Attack Shark X6 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA61",
        "wired_pid": ""
      }
    ],
    "products": [
      "x6"
    ],
    "keywords": "攻击鲨 Attack Shark X6 鼠标 Attack Shark"
  },
  "io-nova-se": {
    "id": "io-nova-se",
    "label": "IO Nova SE 鼠标",
    "vendor": "IO by Red Square",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "FA60",
        "wired_pid": ""
      },
      {
        "vid": "1D57",
        "pid": "2015",
        "wired_pid": ""
      }
    ],
    "products": [
      "nova se"
    ],
    "keywords": "IO Nova SE 鼠标 IO"
  },
  "attack-shark-v3-pro": {
    "id": "attack-shark-v3-pro",
    "label": "攻击鲨 Attack Shark V3 Pro 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "v3 pro"
    ],
    "keywords": "攻击鲨 Attack Shark V3 Pro 鼠标 Attack Shark"
  },
  "attack-shark-v3": {
    "id": "attack-shark-v3",
    "label": "攻击鲨 Attack Shark V3 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "v3"
    ],
    "keywords": "攻击鲨 Attack Shark V3 鼠标 Attack Shark"
  },
  "attack-shark-x3-pro": {
    "id": "attack-shark-x3-pro",
    "label": "攻击鲨 Attack Shark X3 Pro 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x3 pro"
    ],
    "keywords": "攻击鲨 Attack Shark X3 Pro 鼠标 Attack Shark"
  },
  "attack-shark-x3": {
    "id": "attack-shark-x3",
    "label": "攻击鲨 Attack Shark X3 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x3"
    ],
    "keywords": "攻击鲨 Attack Shark X3 鼠标 Attack Shark"
  },
  "attack-shark-x1": {
    "id": "attack-shark-x1",
    "label": "攻击鲨 Attack Shark X1 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x1"
    ],
    "keywords": "攻击鲨 Attack Shark X1 鼠标 Attack Shark"
  },
  "attack-shark-x11-pro": {
    "id": "attack-shark-x11-pro",
    "label": "攻击鲨 Attack Shark X11 Pro 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x11 pro"
    ],
    "keywords": "攻击鲨 Attack Shark X11 Pro 鼠标 Attack Shark"
  },
  "attack-shark-x8-se": {
    "id": "attack-shark-x8-se",
    "label": "攻击鲨 Attack Shark X8 SE 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x8 se"
    ],
    "keywords": "攻击鲨 Attack Shark X8 SE 鼠标 Attack Shark"
  },
  "attack-shark-x8-plus": {
    "id": "attack-shark-x8-plus",
    "label": "攻击鲨 Attack Shark X8 Plus 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "x8 plus"
    ],
    "keywords": "攻击鲨 Attack Shark X8 Plus 鼠标 Attack Shark"
  },
  "attack-shark-g3-pro": {
    "id": "attack-shark-g3-pro",
    "label": "攻击鲨 Attack Shark G3 Pro 鼠标",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "g3 pro"
    ],
    "keywords": "攻击鲨 Attack Shark G3 Pro 鼠标 Attack Shark"
  },
  "delux-m600-pro": {
    "id": "delux-m600-pro",
    "label": "多彩 DELUX M600 Pro 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "m600 pro"
    ],
    "keywords": "多彩 DELUX M600 Pro 鼠标 多彩 DELUX"
  },
  "delux-m900-pro": {
    "id": "delux-m900-pro",
    "label": "多彩 DELUX M900 Pro 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "m900 pro"
    ],
    "keywords": "多彩 DELUX M900 Pro 鼠标 多彩 DELUX"
  },
  "delux-m900-mini": {
    "id": "delux-m900-mini",
    "label": "多彩 DELUX M900 Mini 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "m900 mini"
    ],
    "keywords": "多彩 DELUX M900 Mini 鼠标 多彩 DELUX"
  },
  "furycube-f1": {
    "id": "furycube-f1",
    "label": "FURYCUBE F1 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "f1"
    ],
    "keywords": "FURYCUBE F1 鼠标 FURYCUBE"
  },
  "furycube-f1-pro": {
    "id": "furycube-f1-pro",
    "label": "FURYCUBE F1 Pro 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "f1 pro"
    ],
    "keywords": "FURYCUBE F1 Pro 鼠标 FURYCUBE"
  },
  "furycube-f3": {
    "id": "furycube-f3",
    "label": "FURYCUBE F3 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "f3"
    ],
    "keywords": "FURYCUBE F3 鼠标 FURYCUBE"
  },
  "furycube-g3": {
    "id": "furycube-g3",
    "label": "FURYCUBE G3 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "g3"
    ],
    "keywords": "FURYCUBE G3 鼠标 FURYCUBE"
  },
  "furycube-g9": {
    "id": "furycube-g9",
    "label": "FURYCUBE G9 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "g9"
    ],
    "keywords": "FURYCUBE G9 鼠标 FURYCUBE"
  },
  "furycube-g9-pro": {
    "id": "furycube-g9-pro",
    "label": "FURYCUBE G9 Pro 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "g9 pro"
    ],
    "keywords": "FURYCUBE G9 Pro 鼠标 FURYCUBE"
  },
  "furycube-g13s": {
    "id": "furycube-g13s",
    "label": "FURYCUBE G13S 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "g13s"
    ],
    "keywords": "FURYCUBE G13S 鼠标 FURYCUBE"
  },
  "mambasnake-m3": {
    "id": "mambasnake-m3",
    "label": "MAMBASNAKE M3 鼠标",
    "vendor": "MAMBASNAKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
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
      }
    ],
    "products": [
      "mambasnake m3"
    ],
    "keywords": "MAMBASNAKE M3 鼠标 MAMBASNAKE"
  },
  "lingbao-lb-m1pro": {
    "id": "lingbao-lb-m1pro",
    "label": "凌豹 LEOBOG LB-M1Pro 鼠标",
    "vendor": "凌豹 LEOBOG",
    "profile": "lingbao-m1pro",
    "known_ids": [
      {
        "vid": "088D",
        "pid": "052E",
        "wired_pid": ""
      }
    ],
    "products": [
      "m1pro"
    ],
    "keywords": "凌豹 LEOBOG LB-M1Pro 鼠标 088D 052E"
  },
  "lingbao-m1pro": {
    "id": "lingbao-m1pro",
    "label": "凌豹 LEOBOG M1 Pro 鼠标",
    "vendor": "凌豹 LEOBOG",
    "profile": "lingbao-m1pro",
    "known_ids": [
      {
        "vid": "088D",
        "pid": "052F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "凌豹 LEOBOG M1 Pro 鼠标 088D 052F"
  },
  "incott-g23-pro": {
    "id": "incott-g23-pro",
    "label": "因科特 Incott G23 Pro 鼠标",
    "vendor": "因科特 Incott",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "incott-g23",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "622C",
        "wired_pid": ""
      }
    ],
    "products": [
      "g23 pro"
    ],
    "keywords": "因科特 Incott G23 Pro 鼠标 因科特 Incott"
  },
  "incott-ghero": {
    "id": "incott-ghero",
    "label": "因科特 Incott Ghero 鼠标",
    "vendor": "因科特 Incott",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "incott-g23",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "622C",
        "wired_pid": ""
      }
    ],
    "products": [
      "ghero"
    ],
    "keywords": "因科特 Incott Ghero 鼠标 因科特 Incott"
  },
  "incott-g23": {
    "id": "incott-g23",
    "label": "因科特 Incott G23 鼠标",
    "vendor": "因科特 Incott",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "incott-g23",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "522C",
        "wired_pid": ""
      }
    ],
    "products": [
      "g23"
    ],
    "keywords": "因科特 Incott G23 鼠标 因科特 Incott"
  },
  "incott-g24": {
    "id": "incott-g24",
    "label": "因科特 Incott G24 鼠标",
    "vendor": "因科特 Incott",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "incott-g23",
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
    "products": [
      "g24"
    ],
    "keywords": "因科特 Incott G24 鼠标 因科特 Incott"
  },
  "incott-zero": {
    "id": "incott-zero",
    "label": "因科特 Incott Zero 鼠标",
    "vendor": "因科特 Incott",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "incott-g23",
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
    "products": [
      "zero"
    ],
    "keywords": "因科特 Incott Zero 鼠标 因科特 Incott"
  },
  "ninjutso-sora-v2-wired": {
    "id": "ninjutso-sora-v2-wired",
    "label": "Ninjutso Sora V2 有线鼠标",
    "vendor": "Ninjutso",
    "profile": "ninjutso-sora-v2",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "AE11",
        "wired_pid": ""
      }
    ],
    "products": [
      "sora v2"
    ],
    "keywords": "Ninjutso Sora V2 AE11"
  },
  "ninjutso-sora-v2": {
    "id": "ninjutso-sora-v2",
    "label": "Ninjutso Sora V2 鼠标",
    "vendor": "Ninjutso",
    "profile": "ninjutso-sora-v2",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "AE1C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Ninjutso Sora V2 鼠标"
  },
  "endgame-op1we": {
    "id": "endgame-op1we",
    "label": "Endgame Gear OP1we 鼠标",
    "vendor": "Endgame Gear",
    "profile": "endgame-gear",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1961",
        "wired_pid": ""
      }
    ],
    "products": [
      "op1we"
    ],
    "keywords": "Endgame Gear OP1we 1961"
  },
  "endgame-op1w-4k": {
    "id": "endgame-op1w-4k",
    "label": "Endgame Gear OP1w 4K 鼠标",
    "vendor": "Endgame Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "endgame-gear",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1970",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1972",
        "wired_pid": ""
      }
    ],
    "products": [
      "op1w 4k"
    ],
    "keywords": "Endgame Gear OP1w 4K 鼠标 Endgame Gear"
  },
  "endgame-op1w-4k-v2": {
    "id": "endgame-op1w-4k-v2",
    "label": "Endgame Gear OP1w 4K v2 鼠标",
    "vendor": "Endgame Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "endgame-gear",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1970",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1984",
        "wired_pid": ""
      }
    ],
    "products": [
      "op1w 4k v2"
    ],
    "keywords": "Endgame Gear OP1w 4K v2 鼠标 Endgame Gear"
  },
  "endgame-xm2w-4k": {
    "id": "endgame-xm2w-4k",
    "label": "Endgame Gear XM2w 4K 鼠标",
    "vendor": "Endgame Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "endgame-gear",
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
      }
    ],
    "products": [
      "xm2w 4k"
    ],
    "keywords": "Endgame Gear XM2w 4K 鼠标 Endgame Gear"
  },
  "endgame-xm2w-4k-v2": {
    "id": "endgame-xm2w-4k-v2",
    "label": "Endgame Gear XM2w 4K v2 鼠标",
    "vendor": "Endgame Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "endgame-gear",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1970",
        "wired_pid": ""
      },
      {
        "vid": "3367",
        "pid": "1982",
        "wired_pid": ""
      }
    ],
    "products": [
      "xm2w 4k v2"
    ],
    "keywords": "Endgame Gear XM2w 4K v2 鼠标 Endgame Gear"
  },
  "vaxee-8k-receiver": {
    "id": "vaxee-8k-receiver",
    "label": "VAXEE / ZYGEN 8K 接收器",
    "vendor": "VAXEE",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "2002",
        "wired_pid": ""
      }
    ],
    "products": [
      "xe v2",
      "np-01"
    ],
    "keywords": "VAXEE ZYGEN 8K 2002 XE V2 NP-01",
    "icon": "mouse"
  },
  "vaxee-3057": {
    "id": "vaxee-3057",
    "label": "VAXEE / ZYGEN 接收器",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "0005",
        "wired_pid": ""
      },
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
        "pid": "2001",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VAXEE / ZYGEN 接收器 VAXEE"
  },
  "vaxee-ax-wireless": {
    "id": "vaxee-ax-wireless",
    "label": "VAXEE AX Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1005",
        "wired_pid": ""
      }
    ],
    "products": [
      "ax wireless"
    ],
    "keywords": "VAXEE AX Wireless 鼠标 VAXEE"
  },
  "vaxee-e1-wireless": {
    "id": "vaxee-e1-wireless",
    "label": "VAXEE E1 Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1010",
        "wired_pid": ""
      }
    ],
    "products": [
      "e1 wireless"
    ],
    "keywords": "VAXEE E1 Wireless 鼠标 VAXEE"
  },
  "vaxee-np01-ergo-wireless": {
    "id": "vaxee-np01-ergo-wireless",
    "label": "VAXEE NP-01 Ergo Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01 ergo"
    ],
    "keywords": "VAXEE NP-01 Ergo Wireless 鼠标 VAXEE"
  },
  "vaxee-np01-wireless": {
    "id": "vaxee-np01-wireless",
    "label": "VAXEE NP-01 Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1006",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01 wireless"
    ],
    "keywords": "VAXEE NP-01 Wireless 鼠标 VAXEE"
  },
  "vaxee-np01s-ergo-wireless": {
    "id": "vaxee-np01s-ergo-wireless",
    "label": "VAXEE NP-01S Ergo Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1013",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01s ergo"
    ],
    "keywords": "VAXEE NP-01S Ergo Wireless 鼠标 VAXEE"
  },
  "vaxee-np01s-v2-wireless": {
    "id": "vaxee-np01s-v2-wireless",
    "label": "VAXEE NP-01S V2 Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1011",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01s v2"
    ],
    "keywords": "VAXEE NP-01S V2 Wireless 鼠标 VAXEE"
  },
  "vaxee-np01s-v3-wireless": {
    "id": "vaxee-np01s-v3-wireless",
    "label": "VAXEE NP-01S V3 Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1014",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01s v3"
    ],
    "keywords": "VAXEE NP-01S V3 Wireless 鼠标 VAXEE"
  },
  "vaxee-np01s-wireless": {
    "id": "vaxee-np01s-wireless",
    "label": "VAXEE NP-01S Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1004",
        "wired_pid": ""
      }
    ],
    "products": [
      "np-01s wireless"
    ],
    "keywords": "VAXEE NP-01S Wireless 鼠标 VAXEE"
  },
  "vaxee-ninjutso-sora": {
    "id": "vaxee-ninjutso-sora",
    "label": "VAXEE × Ninjutso Sora 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1009",
        "wired_pid": ""
      }
    ],
    "products": [
      "ninjutso sora"
    ],
    "keywords": "VAXEE × Ninjutso Sora 鼠标 VAXEE"
  },
  "vaxee-xe-v2-wireless": {
    "id": "vaxee-xe-v2-wireless",
    "label": "VAXEE XE V2 Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1012",
        "wired_pid": ""
      }
    ],
    "products": [
      "xe v2"
    ],
    "keywords": "VAXEE XE V2 Wireless 鼠标 VAXEE"
  },
  "vaxee-xe-wireless": {
    "id": "vaxee-xe-wireless",
    "label": "VAXEE XE Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1003",
        "wired_pid": ""
      }
    ],
    "products": [
      "xe wireless"
    ],
    "keywords": "VAXEE XE Wireless 鼠标 VAXEE"
  },
  "vaxee-xe-s-wireless": {
    "id": "vaxee-xe-s-wireless",
    "label": "VAXEE XE-S Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1007",
        "wired_pid": ""
      }
    ],
    "products": [
      "xe-s wireless"
    ],
    "keywords": "VAXEE XE-S Wireless 鼠标 VAXEE"
  },
  "vaxee-xe-s-l-wireless": {
    "id": "vaxee-xe-s-l-wireless",
    "label": "VAXEE XE-S-L Wireless 鼠标",
    "vendor": "VAXEE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vaxee-3057",
    "known_ids": [
      {
        "vid": "3057",
        "pid": "1008",
        "wired_pid": ""
      }
    ],
    "products": [
      "xe-s-l"
    ],
    "keywords": "VAXEE XE-S-L Wireless 鼠标 VAXEE"
  },
  "aula-kunlun-l5-ultra": {
    "id": "aula-kunlun-l5-ultra",
    "label": "狼蛛 AULA 昆仑 L5 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F1A",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F0C",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [
      "l5"
    ],
    "keywords": "狼蛛 AULA 昆仑 L5 Ultra 鼠标 AULA 昆仑 L5 Ultra 2F0C 28F9 2F1A"
  },
  "aula-x5": {
    "id": "aula-x5",
    "label": "狼蛛 AULA 昆仑 X5 鼠标",
    "vendor": "狼蛛 AULA",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F20",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AULA 狼蛛 昆仑 X5 Kunlun X5 鼠标 2F20 28F9"
  },
  "eweadn-s7": {
    "id": "eweadn-s7",
    "label": "前行者 EWEADN S7 无线鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "1033",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1055",
        "wired_pid": ""
      }
    ],
    "products": [
      "eweadn s7"
    ],
    "keywords": "前行者 EWEADN S7 无线鼠标 前行者 EWEADN"
  },
  "eweadn-s9": {
    "id": "eweadn-s9",
    "label": "前行者 EWEADN S9 无线鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "1033",
        "wired_pid": ""
      },
      {
        "vid": "372E",
        "pid": "1055",
        "wired_pid": ""
      }
    ],
    "products": [
      "eweadn s9"
    ],
    "keywords": "前行者 EWEADN S9 无线鼠标 前行者 EWEADN"
  },
  "attack-shark-x98": {
    "id": "attack-shark-x98",
    "label": "攻击鲨 Attack Shark X98 键盘",
    "vendor": "攻击鲨 Attack Shark",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-max-plus",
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
      }
    ],
    "products": [
      "x98"
    ],
    "keywords": "攻击鲨 Attack Shark X98 键盘 1A2C 8FFF A034"
  },
  "ajazz-ak820-max-plus": {
    "id": "ajazz-ak820-max-plus",
    "label": "黑爵 AJAZZ AK820 Max Plus 键盘",
    "vendor": "黑爵 AJAZZ",
    "profile": "ajazz-ak820-max-plus",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "A036",
        "wired_pid": ""
      }
    ],
    "products": [
      "ak820 max plus",
      "ak820"
    ],
    "keywords": "AJAZZ 黑爵 AK820 Max Plus XY 键盘",
    "icon": "keyboard"
  },
  "fl980-v3": {
    "id": "fl980-v3",
    "label": "腹灵 FL-ESPORTS FL980 V3 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4015",
        "wired_pid": ""
      }
    ],
    "products": [
      "fl980"
    ],
    "keywords": "FL980 V3 4015"
  },
  "wob-rainy-s1": {
    "id": "wob-rainy-s1",
    "label": "WOB WOBKEY Rainy S1 无线鼠标",
    "vendor": "WOB / PMO",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5043",
        "wired_pid": ""
      }
    ],
    "products": [
      "rainy s1"
    ],
    "keywords": "WOB WOBKEY Rainy S1 无线鼠标 WOB / PMO 3151 5043"
  },
  "rongyuan-keyboard": {
    "id": "rongyuan-keyboard",
    "label": "容源 Rongyuan 2.4G 键盘接收器",
    "vendor": "容源 Rongyuan",
    "profile": "rongyuan-keyboard",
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
      }
    ],
    "products": [],
    "keywords": "Rongyuan 容源 接收器 键盘 2.4G 键盘接收器"
  },
  "leobog-hi87-pro": {
    "id": "leobog-hi87-pro",
    "label": "莱奥伯格 LEOBOG Hi87 Pro 键盘",
    "vendor": "莱奥伯格 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "vgn-beiying-kb",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "02D7",
        "wired_pid": ""
      }
    ],
    "products": [
      "hi87 pro"
    ],
    "keywords": "莱奥伯格 LEOBOG Hi87 Pro 键盘 莱奥伯格 LEOBOG"
  },
  "leobog-x98-pro": {
    "id": "leobog-x98-pro",
    "label": "莱奥伯格 LEOBOG X98 Pro 键盘",
    "vendor": "莱奥伯格 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "vgn-beiying-kb",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "02D7",
        "wired_pid": ""
      }
    ],
    "products": [
      "x98 pro"
    ],
    "keywords": "莱奥伯格 LEOBOG X98 Pro 键盘 莱奥伯格 LEOBOG"
  },
  "vgn-beiying-kb": {
    "id": "vgn-beiying-kb",
    "label": "VGN 北影 2.4G 键盘",
    "vendor": "VGN",
    "profile": "vgn-beiying-kb",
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
      }
    ],
    "products": [],
    "keywords": "VGN 北影 beiying 键盘 2.4G"
  },
  "logitech-g522": {
    "id": "logitech-g522",
    "label": "罗技 Logitech G522 LIGHTSPEED 耳机",
    "vendor": "罗技 Logitech",
    "profile": "logitech-centurion",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B18",
        "wired_pid": ""
      }
    ],
    "products": [
      "g522"
    ],
    "keywords": "Logitech G522 LIGHTSPEED 0B18"
  },
  "logitech-g325": {
    "id": "logitech-g325",
    "label": "罗技 Logitech G325 耳机",
    "vendor": "罗技 Logitech",
    "profile": "logitech-g325",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B21",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Logitech 罗技 G325 耳机"
  },
  "msi-clutch-gm41": {
    "id": "msi-clutch-gm41",
    "label": "微星 MSI Clutch GM41 Lightweight Wireless 鼠标",
    "vendor": "微星 MSI",
    "profile": "msi-clutch-gm31",
    "known_ids": [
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
    "products": [
      "gm41"
    ],
    "keywords": "MSI Clutch GM41 Lightweight Wireless 0D4B 0D4C"
  },
  "hecate-g3m-pro-ultra": {
    "id": "hecate-g3m-pro-ultra",
    "label": "漫步者 HECATE G3M PRO 升级版 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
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
      }
    ],
    "products": [
      "g3m pro"
    ],
    "keywords": "漫步者 HECATE G3M PRO 升级版 鼠标 漫步者 HECATE"
  },
  "hecate-g3m-ultra": {
    "id": "hecate-g3m-ultra",
    "label": "漫步者 HECATE G3M ULTRA 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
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
        "vid": "35BB",
        "pid": "D019",
        "wired_pid": "D018"
      }
    ],
    "products": [
      "g3m ultra"
    ],
    "keywords": "漫步者 HECATE G3M ULTRA 鼠标 漫步者 HECATE"
  },
  "dareu-a950-wired": {
    "id": "dareu-a950-wired",
    "label": "达尔优 DAREU A950 有线鼠标",
    "vendor": "达尔优 DAREU",
    "profile": "compx-feature-17b",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1084",
        "wired_pid": ""
      }
    ],
    "products": [
      "a950"
    ],
    "keywords": "DAREU A950 wired 1084 CompX"
  },
  "dareu-a955-wired": {
    "id": "dareu-a955-wired",
    "label": "达尔优 DAREU A955 有线鼠标",
    "vendor": "达尔优 DAREU",
    "profile": "compx-feature-17b",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1097",
        "wired_pid": ""
      }
    ],
    "products": [
      "a955"
    ],
    "keywords": "DAREU A955 wired 1097 CompX"
  },
  "vgn-f1": {
    "id": "vgn-f1",
    "label": "VGN 蜻蜓 F1 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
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
    "products": [
      "vgn f1"
    ],
    "keywords": "VGN 蜻蜓 F1 鼠标 VGN / Fantech"
  },
  "fantech-helios-go-xd5": {
    "id": "fantech-helios-go-xd5",
    "label": "Fantech Helios Go XD5 鼠标",
    "vendor": "Fantech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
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
    "products": [
      "xd5",
      "helios"
    ],
    "keywords": "Fantech Helios Go XD5 鼠标 VGN / Fantech"
  },
  "irocks-m31r": {
    "id": "irocks-m31r",
    "label": "iRocks M31R 鼠标",
    "vendor": "iRocks",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
      {
        "vid": "14A5",
        "pid": "C009",
        "wired_pid": ""
      }
    ],
    "products": [
      "m31r"
    ],
    "keywords": "iRocks M31R 鼠标 CompX 公版"
  },
  "dareu-em901x": {
    "id": "dareu-em901x",
    "label": "达尔优 DAREU EM901X 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1074",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1090",
        "wired_pid": ""
      }
    ],
    "products": [
      "em901x"
    ],
    "keywords": "达尔优 DAREU EM901X 鼠标 CompX 公版"
  },
  "sharkoon-sgm50w": {
    "id": "sharkoon-sgm50w",
    "label": "旋刚 Sharkoon SGM50W 鼠标",
    "vendor": "旋刚 Sharkoon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1125",
        "wired_pid": ""
      }
    ],
    "products": [
      "sgm50w"
    ],
    "keywords": "旋刚 Sharkoon SGM50W 鼠标 CompX 公版"
  },
  "rapoo-7b-receiver": {
    "id": "rapoo-7b-receiver",
    "label": "雷柏 Rapoo Gaming Device 接收器",
    "vendor": "雷柏 Rapoo",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1214",
        "wired_pid": ""
      },
      {
        "vid": "24AE",
        "pid": "1601",
        "wired_pid": ""
      }
    ],
    "products": [
      "rapoo",
      "vt"
    ],
    "keywords": "Rapoo 7B 1214 1601",
    "icon": "mouse"
  },
  "rapoo-vt9-pro": {
    "id": "rapoo-vt9-pro",
    "label": "雷柏 Rapoo VT9 Pro 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "185A",
        "wired_pid": ""
      }
    ],
    "products": [
      "vt9 pro"
    ],
    "keywords": "雷柏 Rapoo VT9 Pro 鼠标 雷柏 Rapoo"
  },
  "rapoo-vt9-air": {
    "id": "rapoo-vt9-air",
    "label": "雷柏 Rapoo VT9 Air 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1200",
        "wired_pid": ""
      }
    ],
    "products": [
      "vt9 air"
    ],
    "keywords": "雷柏 Rapoo VT9 Air 鼠标 雷柏 Rapoo"
  },
  "rapoo-mt760": {
    "id": "rapoo-mt760",
    "label": "雷柏 Rapoo MT760 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1870",
        "wired_pid": ""
      }
    ],
    "products": [
      "mt760"
    ],
    "keywords": "雷柏 Rapoo MT760 鼠标 雷柏 Rapoo"
  },
  "rapoo-vt1-pro-max": {
    "id": "rapoo-vt1-pro-max",
    "label": "雷柏 Rapoo VT1 Pro Max 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1233",
        "wired_pid": "4433"
      }
    ],
    "products": [
      "vt1 pro max"
    ],
    "keywords": "雷柏 Rapoo VT1 Pro Max 鼠标 雷柏 Rapoo"
  },
  "rapoo-vt3-pro-max": {
    "id": "rapoo-vt3-pro-max",
    "label": "雷柏 Rapoo VT3 Pro Max 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-7b-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1244",
        "wired_pid": ""
      }
    ],
    "products": [
      "vt3 pro max"
    ],
    "keywords": "雷柏 Rapoo VT3 Pro Max 鼠标 雷柏 Rapoo"
  },
  "rapoo-vt0": {
    "id": "rapoo-vt0",
    "label": "雷柏 Rapoo VT0 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1410",
        "wired_pid": "4610"
      }
    ],
    "products": [
      "vt0"
    ],
    "keywords": "雷柏 Rapoo VT0 VT 鼠标"
  },
  "rapoo-vt0-air-max": {
    "id": "rapoo-vt0-air-max",
    "label": "雷柏 Rapoo VT0 Air MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A1",
        "wired_pid": "46A1"
      }
    ],
    "products": [
      "vt0 air max"
    ],
    "keywords": "雷柏 Rapoo VT0 Air MAX VT 鼠标"
  },
  "rapoo-vt0-max": {
    "id": "rapoo-vt0-max",
    "label": "雷柏 Rapoo VT0 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1420",
        "wired_pid": "4620"
      }
    ],
    "products": [
      "vt0 max"
    ],
    "keywords": "雷柏 Rapoo VT0 MAX VT 鼠标"
  },
  "rapoo-vt0-max-master": {
    "id": "rapoo-vt0-max-master",
    "label": "雷柏 Rapoo VT0 MAX MASTER 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "144A",
        "wired_pid": "464A"
      }
    ],
    "products": [
      "vt0 max master"
    ],
    "keywords": "雷柏 Rapoo VT0 MAX MASTER VT 鼠标"
  },
  "rapoo-vt1": {
    "id": "rapoo-vt1",
    "label": "雷柏 Rapoo VT1 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1415",
        "wired_pid": "4615"
      }
    ],
    "products": [
      "vt1"
    ],
    "keywords": "雷柏 Rapoo VT1 VT 鼠标"
  },
  "rapoo-vt1-max": {
    "id": "rapoo-vt1-max",
    "label": "雷柏 Rapoo VT1 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1444",
        "wired_pid": "4644"
      }
    ],
    "products": [
      "vt1 max"
    ],
    "keywords": "雷柏 Rapoo VT1 MAX VT 鼠标"
  },
  "rapoo-vt1s-max-v2": {
    "id": "rapoo-vt1s-max-v2",
    "label": "雷柏 Rapoo VT1S MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0A",
        "wired_pid": "4B0A"
      }
    ],
    "products": [
      "vt1s max v2"
    ],
    "keywords": "雷柏 Rapoo VT1S MAX V2 VT 鼠标"
  },
  "rapoo-vt1s-v2": {
    "id": "rapoo-vt1s-v2",
    "label": "雷柏 Rapoo VT1S V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "146A",
        "wired_pid": "466A"
      }
    ],
    "products": [
      "vt1s v2"
    ],
    "keywords": "雷柏 Rapoo VT1S V2 VT 鼠标"
  },
  "rapoo-vt2": {
    "id": "rapoo-vt2",
    "label": "雷柏 Rapoo VT2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1422",
        "wired_pid": "4622"
      }
    ],
    "products": [
      "vt2"
    ],
    "keywords": "雷柏 Rapoo VT2 VT 鼠标"
  },
  "rapoo-vt2-air-max-v2": {
    "id": "rapoo-vt2-air-max-v2",
    "label": "雷柏 Rapoo VT2 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B12",
        "wired_pid": "4B12"
      }
    ],
    "products": [
      "vt2 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT2 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt2-max": {
    "id": "rapoo-vt2-max",
    "label": "雷柏 Rapoo VT2 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1423",
        "wired_pid": "4623"
      }
    ],
    "products": [
      "vt2 max"
    ],
    "keywords": "雷柏 Rapoo VT2 MAX VT 鼠标"
  },
  "rapoo-vt2-max-master-v2": {
    "id": "rapoo-vt2-max-master-v2",
    "label": "雷柏 Rapoo VT2 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1475",
        "wired_pid": "4675"
      }
    ],
    "products": [
      "vt2 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT2 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt2-max-v2": {
    "id": "rapoo-vt2-max-v2",
    "label": "雷柏 Rapoo VT2 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B09",
        "wired_pid": "4B09"
      }
    ],
    "products": [
      "vt2 max v2"
    ],
    "keywords": "雷柏 Rapoo VT2 MAX V2 VT 鼠标"
  },
  "rapoo-vt2-v2": {
    "id": "rapoo-vt2-v2",
    "label": "雷柏 Rapoo VT2 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1468",
        "wired_pid": "4668"
      }
    ],
    "products": [
      "vt2 v2"
    ],
    "keywords": "雷柏 Rapoo VT2 V2 VT 鼠标"
  },
  "rapoo-vt2k-max": {
    "id": "rapoo-vt2k-max",
    "label": "雷柏 Rapoo VT2K MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A4",
        "wired_pid": "46A4"
      }
    ],
    "products": [
      "vt2k max"
    ],
    "keywords": "雷柏 Rapoo VT2K MAX VT 鼠标"
  },
  "rapoo-vt2s-air-max-v2": {
    "id": "rapoo-vt2s-air-max-v2",
    "label": "雷柏 Rapoo VT2S Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B13",
        "wired_pid": "4B13"
      }
    ],
    "products": [
      "vt2s air max v2"
    ],
    "keywords": "雷柏 Rapoo VT2S Air MAX V2 VT 鼠标"
  },
  "rapoo-vt2s-max-master-v2": {
    "id": "rapoo-vt2s-max-master-v2",
    "label": "雷柏 Rapoo VT2S MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1476",
        "wired_pid": "4676"
      }
    ],
    "products": [
      "vt2s max master v2"
    ],
    "keywords": "雷柏 Rapoo VT2S MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt2s-max-v2": {
    "id": "rapoo-vt2s-max-v2",
    "label": "雷柏 Rapoo VT2S MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B04",
        "wired_pid": "4B04"
      }
    ],
    "products": [
      "vt2s max v2"
    ],
    "keywords": "雷柏 Rapoo VT2S MAX V2 VT 鼠标"
  },
  "rapoo-vt2s-v2": {
    "id": "rapoo-vt2s-v2",
    "label": "雷柏 Rapoo VT2S V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "145D",
        "wired_pid": "465D"
      }
    ],
    "products": [
      "vt2s v2"
    ],
    "keywords": "雷柏 Rapoo VT2S V2 VT 鼠标"
  },
  "rapoo-vt3": {
    "id": "rapoo-vt3",
    "label": "雷柏 Rapoo VT3 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1412",
        "wired_pid": "4612"
      }
    ],
    "products": [
      "vt3"
    ],
    "keywords": "雷柏 Rapoo VT3 VT 鼠标"
  },
  "rapoo-vt3-air-max-v2": {
    "id": "rapoo-vt3-air-max-v2",
    "label": "雷柏 Rapoo VT3 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0C",
        "wired_pid": "4B0C"
      }
    ],
    "products": [
      "vt3 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT3 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt3-max": {
    "id": "rapoo-vt3-max",
    "label": "雷柏 Rapoo VT3 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1417",
        "wired_pid": "4617"
      }
    ],
    "products": [
      "vt3 max"
    ],
    "keywords": "雷柏 Rapoo VT3 MAX VT 鼠标"
  },
  "rapoo-vt3-max-master-v2": {
    "id": "rapoo-vt3-max-master-v2",
    "label": "雷柏 Rapoo VT3 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "146D",
        "wired_pid": "466D"
      }
    ],
    "products": [
      "vt3 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT3 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt3-max-v2": {
    "id": "rapoo-vt3-max-v2",
    "label": "雷柏 Rapoo VT3 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B06",
        "wired_pid": "4B06"
      }
    ],
    "products": [
      "vt3 max v2"
    ],
    "keywords": "雷柏 Rapoo VT3 MAX V2 VT 鼠标"
  },
  "rapoo-vt3-pro-v2": {
    "id": "rapoo-vt3-pro-v2",
    "label": "雷柏 Rapoo VT3 PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A5",
        "wired_pid": "46A5"
      }
    ],
    "products": [
      "vt3 pro v2"
    ],
    "keywords": "雷柏 Rapoo VT3 PRO V2 VT 鼠标"
  },
  "rapoo-vt3-v2": {
    "id": "rapoo-vt3-v2",
    "label": "雷柏 Rapoo VT3 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1462",
        "wired_pid": "4662"
      }
    ],
    "products": [
      "vt3 v2"
    ],
    "keywords": "雷柏 Rapoo VT3 V2 VT 鼠标"
  },
  "rapoo-vt3s": {
    "id": "rapoo-vt3s",
    "label": "雷柏 Rapoo VT3S 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1411",
        "wired_pid": "4611"
      }
    ],
    "products": [
      "vt3s"
    ],
    "keywords": "雷柏 Rapoo VT3S VT 鼠标"
  },
  "rapoo-vt3s-air-max-v2": {
    "id": "rapoo-vt3s-air-max-v2",
    "label": "雷柏 Rapoo VT3S Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0D",
        "wired_pid": "4B0D"
      }
    ],
    "products": [
      "vt3s air max v2"
    ],
    "keywords": "雷柏 Rapoo VT3S Air MAX V2 VT 鼠标"
  },
  "rapoo-vt3s-air-max": {
    "id": "rapoo-vt3s-air-max",
    "label": "雷柏 Rapoo VT3S Air Max 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A2",
        "wired_pid": "46A2"
      }
    ],
    "products": [
      "vt3s air max"
    ],
    "keywords": "雷柏 Rapoo VT3S Air Max VT 鼠标"
  },
  "rapoo-vt3s-max": {
    "id": "rapoo-vt3s-max",
    "label": "雷柏 Rapoo VT3S MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1421",
        "wired_pid": "4621"
      }
    ],
    "products": [
      "vt3s max"
    ],
    "keywords": "雷柏 Rapoo VT3S MAX VT 鼠标"
  },
  "rapoo-vt3s-max-master": {
    "id": "rapoo-vt3s-max-master",
    "label": "雷柏 Rapoo VT3S MAX MASTER 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "144B",
        "wired_pid": "464B"
      }
    ],
    "products": [
      "vt3s max master"
    ],
    "keywords": "雷柏 Rapoo VT3S MAX MASTER VT 鼠标"
  },
  "rapoo-vt3s-max-master-v2": {
    "id": "rapoo-vt3s-max-master-v2",
    "label": "雷柏 Rapoo VT3S MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "146E",
        "wired_pid": "466E"
      }
    ],
    "products": [
      "vt3s max master v2"
    ],
    "keywords": "雷柏 Rapoo VT3S MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt3s-max-v2": {
    "id": "rapoo-vt3s-max-v2",
    "label": "雷柏 Rapoo VT3S MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B07",
        "wired_pid": "4B07"
      }
    ],
    "products": [
      "vt3s max v2"
    ],
    "keywords": "雷柏 Rapoo VT3S MAX V2 VT 鼠标"
  },
  "rapoo-vt3s-pro-v2": {
    "id": "rapoo-vt3s-pro-v2",
    "label": "雷柏 Rapoo VT3S PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A6",
        "wired_pid": "46A6"
      }
    ],
    "products": [
      "vt3s pro v2"
    ],
    "keywords": "雷柏 Rapoo VT3S PRO V2 VT 鼠标"
  },
  "rapoo-vt3s-v2": {
    "id": "rapoo-vt3s-v2",
    "label": "雷柏 Rapoo VT3S V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1464",
        "wired_pid": "4664"
      }
    ],
    "products": [
      "vt3s v2"
    ],
    "keywords": "雷柏 Rapoo VT3S V2 VT 鼠标"
  },
  "rapoo-vt4-air-max-v2": {
    "id": "rapoo-vt4-air-max-v2",
    "label": "雷柏 Rapoo VT4 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B14",
        "wired_pid": "4B14"
      }
    ],
    "products": [
      "vt4 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT4 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt4-max-master-v2": {
    "id": "rapoo-vt4-max-master-v2",
    "label": "雷柏 Rapoo VT4 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1477",
        "wired_pid": "4677"
      }
    ],
    "products": [
      "vt4 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT4 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt4-max-v2": {
    "id": "rapoo-vt4-max-v2",
    "label": "雷柏 Rapoo VT4 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B03",
        "wired_pid": "4B03"
      }
    ],
    "products": [
      "vt4 max v2"
    ],
    "keywords": "雷柏 Rapoo VT4 MAX V2 VT 鼠标"
  },
  "rapoo-vt4-v2": {
    "id": "rapoo-vt4-v2",
    "label": "雷柏 Rapoo VT4 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "145B",
        "wired_pid": "465B"
      }
    ],
    "products": [
      "vt4 v2"
    ],
    "keywords": "雷柏 Rapoo VT4 V2 VT 鼠标"
  },
  "rapoo-vt6": {
    "id": "rapoo-vt6",
    "label": "雷柏 Rapoo VT6 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1451",
        "wired_pid": "4651"
      }
    ],
    "products": [
      "vt6"
    ],
    "keywords": "雷柏 Rapoo VT6 VT 鼠标"
  },
  "rapoo-vt6-max": {
    "id": "rapoo-vt6-max",
    "label": "雷柏 Rapoo VT6 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1452",
        "wired_pid": "4652"
      }
    ],
    "products": [
      "vt6 max"
    ],
    "keywords": "雷柏 Rapoo VT6 MAX VT 鼠标"
  },
  "rapoo-vt7": {
    "id": "rapoo-vt7",
    "label": "雷柏 Rapoo VT7 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1413",
        "wired_pid": "4613"
      }
    ],
    "products": [
      "vt7"
    ],
    "keywords": "雷柏 Rapoo VT7 VT 鼠标"
  },
  "rapoo-vt7-air-max-v2": {
    "id": "rapoo-vt7-air-max-v2",
    "label": "雷柏 Rapoo VT7 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0E",
        "wired_pid": "4B0E"
      }
    ],
    "products": [
      "vt7 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT7 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt7-max": {
    "id": "rapoo-vt7-max",
    "label": "雷柏 Rapoo VT7 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1416",
        "wired_pid": "4616"
      }
    ],
    "products": [
      "vt7 max"
    ],
    "keywords": "雷柏 Rapoo VT7 MAX VT 鼠标"
  },
  "rapoo-vt7-max-master-v2": {
    "id": "rapoo-vt7-max-master-v2",
    "label": "雷柏 Rapoo VT7 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1470",
        "wired_pid": "4670"
      }
    ],
    "products": [
      "vt7 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT7 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt7-max-v2": {
    "id": "rapoo-vt7-max-v2",
    "label": "雷柏 Rapoo VT7 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B05",
        "wired_pid": "4B05"
      }
    ],
    "products": [
      "vt7 max v2"
    ],
    "keywords": "雷柏 Rapoo VT7 MAX V2 VT 鼠标"
  },
  "rapoo-vt7-pro-v2": {
    "id": "rapoo-vt7-pro-v2",
    "label": "雷柏 Rapoo VT7 PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A7",
        "wired_pid": "46A7"
      }
    ],
    "products": [
      "vt7 pro v2"
    ],
    "keywords": "雷柏 Rapoo VT7 PRO V2 VT 鼠标"
  },
  "rapoo-vt7-v2": {
    "id": "rapoo-vt7-v2",
    "label": "雷柏 Rapoo VT7 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1460",
        "wired_pid": "4660"
      }
    ],
    "products": [
      "vt7 v2"
    ],
    "keywords": "雷柏 Rapoo VT7 V2 VT 鼠标"
  },
  "rapoo-vt7s-air-max-v2": {
    "id": "rapoo-vt7s-air-max-v2",
    "label": "雷柏 Rapoo VT7S Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0F",
        "wired_pid": "4B0F"
      }
    ],
    "products": [
      "vt7s air max v2"
    ],
    "keywords": "雷柏 Rapoo VT7S Air MAX V2 VT 鼠标"
  },
  "rapoo-vt7s-max-master-v2": {
    "id": "rapoo-vt7s-max-master-v2",
    "label": "雷柏 Rapoo VT7S MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1471",
        "wired_pid": "4671"
      }
    ],
    "products": [
      "vt7s max master v2"
    ],
    "keywords": "雷柏 Rapoo VT7S MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt7s-max-v2": {
    "id": "rapoo-vt7s-max-v2",
    "label": "雷柏 Rapoo VT7S MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B02",
        "wired_pid": "4B02"
      }
    ],
    "products": [
      "vt7s max v2"
    ],
    "keywords": "雷柏 Rapoo VT7S MAX V2 VT 鼠标"
  },
  "rapoo-vt7s-pro-v2": {
    "id": "rapoo-vt7s-pro-v2",
    "label": "雷柏 Rapoo VT7S PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A8",
        "wired_pid": "46A8"
      }
    ],
    "products": [
      "vt7s pro v2"
    ],
    "keywords": "雷柏 Rapoo VT7S PRO V2 VT 鼠标"
  },
  "rapoo-vt7s-v2": {
    "id": "rapoo-vt7s-v2",
    "label": "雷柏 Rapoo VT7S V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1459",
        "wired_pid": "4659"
      }
    ],
    "products": [
      "vt7s v2"
    ],
    "keywords": "雷柏 Rapoo VT7S V2 VT 鼠标"
  },
  "rapoo-vt8-air-max-v2": {
    "id": "rapoo-vt8-air-max-v2",
    "label": "雷柏 Rapoo VT8 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B15",
        "wired_pid": "4B15"
      }
    ],
    "products": [
      "vt8 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT8 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt8-max-master-v2": {
    "id": "rapoo-vt8-max-master-v2",
    "label": "雷柏 Rapoo VT8 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1478",
        "wired_pid": "4678"
      }
    ],
    "products": [
      "vt8 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT8 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt8-max-v2": {
    "id": "rapoo-vt8-max-v2",
    "label": "雷柏 Rapoo VT8 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B0B",
        "wired_pid": "4B0B"
      }
    ],
    "products": [
      "vt8 max v2"
    ],
    "keywords": "雷柏 Rapoo VT8 MAX V2 VT 鼠标"
  },
  "rapoo-vt8-v2": {
    "id": "rapoo-vt8-v2",
    "label": "雷柏 Rapoo VT8 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "146C",
        "wired_pid": "466C"
      }
    ],
    "products": [
      "vt8 v2"
    ],
    "keywords": "雷柏 Rapoo VT8 V2 VT 鼠标"
  },
  "rapoo-vt9": {
    "id": "rapoo-vt9",
    "label": "雷柏 Rapoo VT9 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1414",
        "wired_pid": "4614"
      }
    ],
    "products": [
      "vt9"
    ],
    "keywords": "雷柏 Rapoo VT9 VT 鼠标"
  },
  "rapoo-vt9-air-max-v2": {
    "id": "rapoo-vt9-air-max-v2",
    "label": "雷柏 Rapoo VT9 Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B10",
        "wired_pid": "4B10"
      }
    ],
    "products": [
      "vt9 air max v2"
    ],
    "keywords": "雷柏 Rapoo VT9 Air MAX V2 VT 鼠标"
  },
  "rapoo-vt9-max": {
    "id": "rapoo-vt9-max",
    "label": "雷柏 Rapoo VT9 MAX 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1418",
        "wired_pid": "4618"
      }
    ],
    "products": [
      "vt9 max"
    ],
    "keywords": "雷柏 Rapoo VT9 MAX VT 鼠标"
  },
  "rapoo-vt9-max-master-v2": {
    "id": "rapoo-vt9-max-master-v2",
    "label": "雷柏 Rapoo VT9 MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1473",
        "wired_pid": "4673"
      }
    ],
    "products": [
      "vt9 max master v2"
    ],
    "keywords": "雷柏 Rapoo VT9 MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt9-max-v2": {
    "id": "rapoo-vt9-max-v2",
    "label": "雷柏 Rapoo VT9 MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B08",
        "wired_pid": "4B08"
      }
    ],
    "products": [
      "vt9 max v2"
    ],
    "keywords": "雷柏 Rapoo VT9 MAX V2 VT 鼠标"
  },
  "rapoo-vt9-pro-v2": {
    "id": "rapoo-vt9-pro-v2",
    "label": "雷柏 Rapoo VT9 PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14A9",
        "wired_pid": "46A9"
      }
    ],
    "products": [
      "vt9 pro v2"
    ],
    "keywords": "雷柏 Rapoo VT9 PRO V2 VT 鼠标"
  },
  "rapoo-vt9-v2": {
    "id": "rapoo-vt9-v2",
    "label": "雷柏 Rapoo VT9 V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1466",
        "wired_pid": "4666"
      }
    ],
    "products": [
      "vt9 v2"
    ],
    "keywords": "雷柏 Rapoo VT9 V2 VT 鼠标"
  },
  "rapoo-vt9s-air-max-v2": {
    "id": "rapoo-vt9s-air-max-v2",
    "label": "雷柏 Rapoo VT9S Air MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B11",
        "wired_pid": "4B11"
      }
    ],
    "products": [
      "vt9s air max v2"
    ],
    "keywords": "雷柏 Rapoo VT9S Air MAX V2 VT 鼠标"
  },
  "rapoo-vt9s-max-master-v2": {
    "id": "rapoo-vt9s-max-master-v2",
    "label": "雷柏 Rapoo VT9S MAX MASTER V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1474",
        "wired_pid": "4674"
      }
    ],
    "products": [
      "vt9s max master v2"
    ],
    "keywords": "雷柏 Rapoo VT9S MAX MASTER V2 VT 鼠标"
  },
  "rapoo-vt9s-max-v2": {
    "id": "rapoo-vt9s-max-v2",
    "label": "雷柏 Rapoo VT9S MAX V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1B01",
        "wired_pid": "4B01"
      }
    ],
    "products": [
      "vt9s max v2"
    ],
    "keywords": "雷柏 Rapoo VT9S MAX V2 VT 鼠标"
  },
  "rapoo-vt9s-pro-v2": {
    "id": "rapoo-vt9s-pro-v2",
    "label": "雷柏 Rapoo VT9S PRO V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "14AA",
        "wired_pid": "46AA"
      }
    ],
    "products": [
      "vt9s pro v2"
    ],
    "keywords": "雷柏 Rapoo VT9S PRO V2 VT 鼠标"
  },
  "rapoo-vt9s-v2": {
    "id": "rapoo-vt9s-v2",
    "label": "雷柏 Rapoo VT9S V2 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1453",
        "wired_pid": "4653"
      }
    ],
    "products": [
      "vt9s v2"
    ],
    "keywords": "雷柏 Rapoo VT9S V2 VT 鼠标"
  },
  "fractal-scape": {
    "id": "fractal-scape",
    "label": "Fractal Design Scape 耳机",
    "vendor": "Fractal Design",
    "icon": "headset",
    "link": "2.4G",
    "profile": "fractal-scape",
    "known_ids": [
      {
        "vid": "36BC",
        "pid": "0001",
        "wired_pid": ""
      }
    ],
    "products": [
      "scape"
    ],
    "keywords": "Fractal Design Scape 耳机 36BC"
  },
  "waizowl-ogm": {
    "id": "waizowl-ogm",
    "label": "WAIZOWL OGM 鼠标",
    "vendor": "WAIZOWL",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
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
      }
    ],
    "products": [
      "ogm",
      "waizowl"
    ],
    "keywords": "WAIZOWL OGM PRO V2 8K 0727 0728 07A0 0723 0725 鼠标"
  },
  "raigor-mouse": {
    "id": "raigor-mouse",
    "label": "Fantech Raigor 鼠标",
    "vendor": "Fantech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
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
      }
    ],
    "products": [
      "raigor",
      "fantech"
    ],
    "keywords": "Fantech Raigor III 1EA7 0066 0064 32C2 0064 鼠标"
  },
  "havit-houyi-m4prox": {
    "id": "havit-houyi-m4prox",
    "label": "Havit Houyi M4 Pro X 鼠标",
    "vendor": "Havit",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "havit-dexp-ff0f",
    "known_ids": [
      {
        "vid": "32C2",
        "pid": "0027",
        "wired_pid": ""
      }
    ],
    "products": [
      "havit",
      "houyi"
    ],
    "keywords": "Havit Houyi M4 Pro X 32C2 0027 鼠标"
  },
  "dexp-gs-flare": {
    "id": "dexp-gs-flare",
    "label": "DEXP GS Flare 鼠标",
    "vendor": "DEXP",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "havit-dexp-ff0f",
    "known_ids": [
      {
        "vid": "32C2",
        "pid": "0027",
        "wired_pid": ""
      }
    ],
    "products": [
      "dexp",
      "flare"
    ],
    "keywords": "DEXP GS Flare 32C2 0027 鼠标"
  },
  "eweadn-x23-pro": {
    "id": "eweadn-x23-pro",
    "label": "前行者 EWEADN X23 Pro 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "elan-000a-passive",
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
    "products": [
      "x23"
    ],
    "keywords": "前行者 EWEADN X23 Pro 鼠标 04F3 026F 026E"
  },
  "solakaka-sm809-pro": {
    "id": "solakaka-sm809-pro",
    "label": "Solakaka SM809 Pro 鼠标",
    "vendor": "Solakaka",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "elan-000a-passive",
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
    "products": [
      "sm809",
      "mmo"
    ],
    "keywords": "Solakaka SM809 Pro 04F3 026F 026E 鼠标"
  },
  "dareu-ek75pro": {
    "id": "dareu-ek75pro",
    "label": "达尔优 DAREU EK75 Pro 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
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
      }
    ],
    "products": [
      "ek75"
    ],
    "keywords": "DAREU 达尔优 EK75 Pro 260D 0042 0046 键盘"
  },
  "dareu-a980pro": {
    "id": "dareu-a980pro",
    "label": "达尔优 DAREU A980 Pro 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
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
        "pid": "1130",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1166",
        "wired_pid": ""
      }
    ],
    "products": [
      "a980"
    ],
    "keywords": "DAREU 达尔优 A980 Pro 260D 1131 1130 1148 1166 鼠标"
  },
  "keychron-nape": {
    "id": "keychron-nape",
    "label": "渴创 Keychron Nape Pro 轨迹球",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "USB",
    "profile": "keychron-nape",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0440",
        "wired_pid": ""
      }
    ],
    "products": [
      "nape"
    ],
    "keywords": "Keychron Nape Pro 3434 0440 轨迹球"
  },
  "hyperx-cloud2-kingston": {
    "id": "hyperx-cloud2-kingston",
    "label": "极度未知 HyperX Cloud II Wireless（Kingston 版）耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud2-kingston",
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
    "products": [
      "cloud ii",
      "cloud flight s",
      "hyperx"
    ],
    "keywords": "HyperX Cloud II Wireless 0951 1718 Cloud Flight S 16EA 16EB 0B92 耳机"
  },
  "poly-bt600": {
    "id": "poly-bt600",
    "label": "Poly / Plantronics BT600 耳机",
    "vendor": "Poly",
    "icon": "headset",
    "link": "2.4G",
    "profile": "poly-bt600",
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
    "products": [
      "poly",
      "plantronics",
      "voyager"
    ],
    "keywords": "Poly Plantronics BT600 Voyager 8200 UC 047F 02EE 02F7 耳机"
  },
  "xiaomi-mouse2": {
    "id": "xiaomi-mouse2",
    "label": "小米 Xiaomi Gaming Mouse 2 鼠标",
    "vendor": "小米 Xiaomi",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "xiaomi-mouse2",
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
    "products": [
      "xiaomi",
      "gaming mouse 2"
    ],
    "keywords": "Xiaomi 小米 Gaming Mouse 2 游戏鼠标 2717 5111 5110"
  },
  "royal-kludge-mg6pro": {
    "id": "royal-kludge-mg6pro",
    "label": "Royal Kludge MG6 Pro 鼠标",
    "vendor": "Royal Kludge",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "royal-kludge-mg6pro",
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
    "products": [
      "mg6",
      "royal kludge",
      "rk"
    ],
    "keywords": "Royal Kludge RK MG6 Pro 2E3C 00A6 00A5 00E6 00E5 鼠标"
  },
  "niceboy-zircon-660": {
    "id": "niceboy-zircon-660",
    "label": "Genesis Zircon 660 鼠标",
    "vendor": "Genesis",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "niceboy-zircon",
    "known_ids": [
      {
        "vid": "331A",
        "pid": "502D",
        "wired_pid": ""
      }
    ],
    "products": [
      "zircon",
      "genesis",
      "niceboy"
    ],
    "keywords": "Genesis Zircon 660 Niceboy 331A 502D 鼠标"
  },
  "ajazz-aj159p": {
    "id": "ajazz-aj159p",
    "label": "黑爵 AJAZZ AJ159P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-5c2f",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2F",
        "wired_pid": ""
      }
    ],
    "products": [
      "aj159",
      "ajazz"
    ],
    "keywords": "黑爵 AJAZZ AJ159P 鼠标 249A 5C2F"
  },
  "red-square-airox-se": {
    "id": "red-square-airox-se",
    "label": "Red Square Airox SE 鼠标",
    "vendor": "Red Square",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-5c2f",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2F",
        "wired_pid": ""
      }
    ],
    "products": [
      "airox",
      "g300"
    ],
    "keywords": "Red Square Airox SE G300 Meetion 249A 5C2F 鼠标"
  },
  "hyperx-pulsefire-haste-wireless": {
    "id": "hyperx-pulsefire-haste-wireless",
    "label": "极度未知 HyperX Pulsefire Haste / Haste Wireless 鼠标",
    "vendor": "极度未知 HyperX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hyperx-pulsefire-wireless",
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
      }
    ],
    "products": [
      "pulsefire haste"
    ],
    "keywords": "HyperX Pulsefire Haste Haste Wireless 03F0 028E 048E 0F8F 0951 1727 鼠标"
  },
  "hyperx-pulsefire-dart": {
    "id": "hyperx-pulsefire-dart",
    "label": "极度未知 HyperX Pulsefire Dart 鼠标",
    "vendor": "极度未知 HyperX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hyperx-pulsefire-wireless",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "16E1",
        "wired_pid": "16E2"
      }
    ],
    "products": [
      "pulsefire dart"
    ],
    "keywords": "HyperX Pulsefire Dart 0951 16E1 16E2 鼠标"
  },
  "astro-a30": {
    "id": "astro-a30",
    "label": "ASTRO A30 LIGHTSPEED 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-a30-f2",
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
    "products": [
      "a30",
      "astro"
    ],
    "keywords": "ASTRO A30 LIGHTSPEED 9886 0062 0050 004F 耳机"
  },
  "razer-nari-essential": {
    "id": "razer-nari-essential",
    "label": "雷蛇 Razer Nari Essential 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-avnera-headset",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "051E",
        "wired_pid": ""
      }
    ],
    "products": [
      "nari"
    ],
    "keywords": "Razer 雷蛇 Nari Essential 1532 051E 耳机"
  },
  "razer-barracuda-x-2021": {
    "id": "razer-barracuda-x-2021",
    "label": "雷蛇 Razer Barracuda X (2021) 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-avnera-headset",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0536",
        "wired_pid": ""
      }
    ],
    "products": [
      "barracuda x"
    ],
    "keywords": "雷蛇 Razer Barracuda X (2021) 耳机 梭鱼 1532 0536"
  },
  "razer-barracuda-2-4": {
    "id": "razer-barracuda-2-4",
    "label": "雷蛇 Razer Barracuda 2.4 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-barracuda-2-4",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "053C",
        "wired_pid": ""
      }
    ],
    "products": [
      "barracuda"
    ],
    "keywords": "雷蛇 Razer Barracuda 2.4 耳机 梭鱼 1532 053C"
  },
  "razer-kraken-v4": {
    "id": "razer-kraken-v4",
    "label": "雷蛇 Razer Kraken V4 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-kraken-v4",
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
      }
    ],
    "products": [
      "kraken v4"
    ],
    "keywords": "雷蛇 Razer Kraken V4 耳机 北海巨妖 1532 056B 056C"
  },
  "rog-strix-go-wired": {
    "id": "rog-strix-go-wired",
    "label": "华硕 ASUS ROG Strix Go 2.4 (USB) 风行 GO 耳机",
    "vendor": "华硕 ASUS",
    "icon": "headset",
    "link": "USB",
    "profile": "rog-strix-go-wired",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18D7",
        "wired_pid": ""
      }
    ],
    "products": [
      "strix go"
    ],
    "keywords": "华硕 ASUS ROG Strix Go 2.4 (USB) 风行 GO 耳机 风行GO USB 有线 0B05 18D7"
  },
  "razer-lancehead-wireless": {
    "id": "razer-lancehead-wireless",
    "label": "雷蛇 Razer Lancehead Wireless 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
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
      }
    ],
    "products": [
      "lancehead"
    ],
    "keywords": "雷蛇 Razer Lancehead Wireless 鼠标 锐蝮蛇 1532 006F 0070"
  },
  "razer-mamba-wireless": {
    "id": "razer-mamba-wireless",
    "label": "雷蛇 Razer Mamba Wireless 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0072",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0073",
        "wired_pid": ""
      }
    ],
    "products": [
      "mamba"
    ],
    "keywords": "雷蛇 Razer Mamba Wireless 鼠标 曼巴 1532 0072 0073"
  },
  "roccat-kone-pro-air": {
    "id": "roccat-kone-pro-air",
    "label": "ROCCAT 冰豹 Kone Pro Air 鼠标",
    "vendor": "ROCCAT 冰豹",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "roccat-kone-pro-air",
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
    "products": [
      "kone pro"
    ],
    "keywords": "ROCCAT 冰豹 Kone Pro Air 1E7D 2C8E 2C92 鼠标"
  },
  "roccat-kone-xp-air": {
    "id": "roccat-kone-xp-air",
    "label": "ROCCAT 冰豹 Kone XP Air 鼠标",
    "vendor": "ROCCAT 冰豹",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "roccat-kone-xp-air",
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
      }
    ],
    "products": [
      "kone xp"
    ],
    "keywords": "ROCCAT 冰豹 Kone XP Air 1E7D 2CB2 2CB6 鼠标"
  },
  "roccat-syn-max-air": {
    "id": "roccat-syn-max-air",
    "label": "ROCCAT 冰豹 Syn Max Air 耳机",
    "vendor": "ROCCAT 冰豹",
    "icon": "headset",
    "link": "2.4G",
    "profile": "roccat-syn-max-air",
    "known_ids": [
      {
        "vid": "1E7D",
        "pid": "3A3F",
        "wired_pid": ""
      }
    ],
    "products": [
      "syn max"
    ],
    "keywords": "ROCCAT 冰豹 Syn Max Air 1E7D 3A3F 耳机"
  },
  "razer-barracuda-x-2022-ys": {
    "id": "razer-barracuda-x-2022-ys",
    "label": "雷蛇 Razer Barracuda X (2022) 耳机（054E / 0550）",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-barracuda-x-2022-ys",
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
      }
    ],
    "products": [
      "barracuda x"
    ],
    "keywords": "雷蛇 Razer Barracuda X (2022) 耳机（054E / 0550） 梭鱼 1532 054E 0550"
  },
  "jbl-quantum-650": {
    "id": "jbl-quantum-650",
    "label": "JBL Quantum 650 Wireless 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-hidv3",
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
    "products": [
      "quantum 650"
    ],
    "keywords": "JBL Quantum 650 Wireless 0ECB 2125 2126 耳机"
  },
  "ninjutso-ten": {
    "id": "ninjutso-ten",
    "label": "Ninjutso Ten 鼠标",
    "vendor": "Ninjutso",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ninjutso-ten-sora3",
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
      }
    ],
    "products": [
      "ninjutso ten"
    ],
    "keywords": "Ninjutso Ten 鼠标 Ninjutso EB01 E020"
  },
  "ninjutso-ten-air": {
    "id": "ninjutso-ten-air",
    "label": "Ninjutso Ten Air 鼠标",
    "vendor": "Ninjutso",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ninjutso-ten-sora3",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "EA01",
        "wired_pid": ""
      }
    ],
    "products": [
      "ninjutso ten air"
    ],
    "keywords": "Ninjutso Ten Air 鼠标 Ninjutso EA01"
  },
  "ninjutso-ten-air-pro": {
    "id": "ninjutso-ten-air-pro",
    "label": "Ninjutso Ten Air Pro 鼠标",
    "vendor": "Ninjutso",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ninjutso-ten-sora3",
    "known_ids": [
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
    "products": [
      "ninjutso ten air pro"
    ],
    "keywords": "Ninjutso Ten Air Pro 鼠标 Ninjutso EB03 E021"
  },
  "ninjutso-sora-v3": {
    "id": "ninjutso-sora-v3",
    "label": "Ninjutso Sora V3 鼠标",
    "vendor": "Ninjutso",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ninjutso-ten-sora3",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "EB02",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "E010",
        "wired_pid": ""
      }
    ],
    "products": [
      "sora v3"
    ],
    "keywords": "Ninjutso Sora V3 093A EB02 E010 鼠标"
  },
  "sprime-pm1": {
    "id": "sprime-pm1",
    "label": "Sprime PM1 鼠标",
    "vendor": "Sprime",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sprime-pm1",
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
    "products": [
      "pm1"
    ],
    "keywords": "Sprime PM1 1915 AC1C AD8C AC11 AC12 AC13 鼠标"
  },
  "pulsar-x2-v3": {
    "id": "pulsar-x2-v3",
    "label": "派世 Pulsar X2 V3 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "USB",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3402",
        "wired_pid": ""
      }
    ],
    "products": [
      "x2 v3"
    ],
    "keywords": "Pulsar 派世 X2 V3 3710 3402 鼠标"
  },
  "pulsar-x2-v3-es": {
    "id": "pulsar-x2-v3-es",
    "label": "派世 Pulsar X2 V3 eS 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "USB",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3406",
        "wired_pid": ""
      }
    ],
    "products": [
      "x2 v3 es"
    ],
    "keywords": "Pulsar 派世 X2 V3 eS 3710 3406 鼠标"
  },
  "pulsar-8k-dongle": {
    "id": "pulsar-8k-dongle",
    "label": "派世 Pulsar 8K 接收器（X2 V3 等）",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5403",
        "wired_pid": ""
      }
    ],
    "products": [
      "dongle",
      "x2 v3"
    ],
    "keywords": "Pulsar 派世 X2 V3 8K 接收器 3710 5403 鼠标"
  },
  "pulsar-feinmann-fo1": {
    "id": "pulsar-feinmann-fo1",
    "label": "派世 Pulsar Feinmann FO1 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5404",
        "wired_pid": ""
      }
    ],
    "products": [
      "feinmann"
    ],
    "keywords": "Pulsar 派世 Feinmann FO1 3710 5404 鼠标"
  },
  "pulsar-1k-dongle": {
    "id": "pulsar-1k-dongle",
    "label": "派世 Pulsar 1K 接收器",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5402",
        "wired_pid": ""
      }
    ],
    "products": [
      "dongle"
    ],
    "keywords": "Pulsar 派世 1K 接收器 3710 5402 鼠标"
  },
  "pulsar-pro-dongle": {
    "id": "pulsar-pro-dongle",
    "label": "派世 Pulsar PRO 接收器",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-b4",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5405",
        "wired_pid": ""
      }
    ],
    "products": [
      "dongle",
      "pro"
    ],
    "keywords": "Pulsar 派世 PRO Dongle 3710 5405 鼠标"
  },
  "pulsar-zywoo": {
    "id": "pulsar-zywoo",
    "label": "派世 Pulsar ZYWOO The Chosen X 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "USB",
    "profile": "pulsar-b4",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "7401",
        "wired_pid": ""
      }
    ],
    "products": [
      "zywoo"
    ],
    "keywords": "Pulsar 派世 ZYWOO The Chosen X 3710 7401 鼠标"
  },
  "scyrox-v12l": {
    "id": "scyrox-v12l",
    "label": "赛洛斯 Scyrox V12L 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-v12l-v8s",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "0004",
        "wired_pid": ""
      }
    ],
    "products": [
      "v12l"
    ],
    "keywords": "Scyrox 赛洛斯 V12L 395A 0004 鼠标"
  },
  "scyrox-v8s": {
    "id": "scyrox-v8s",
    "label": "赛洛斯 Scyrox V8s 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-v12l-v8s",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "000E",
        "wired_pid": ""
      }
    ],
    "products": [
      "v8s"
    ],
    "keywords": "Scyrox 赛洛斯 V8s 395A 000E 鼠标"
  },
  "8bitdo-retro87": {
    "id": "8bitdo-retro87",
    "label": "八位堂 8BitDo Retro 87 键盘",
    "vendor": "八位堂 8BitDo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "8bitdo-retro87",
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
    "products": [
      "retro 87"
    ],
    "keywords": "8BitDo Retro 87 Keyboard 2DC8 202E 2028 键盘"
  },
  "gamesir-novapro": {
    "id": "gamesir-novapro",
    "label": "盖世小鸡 GameSir NovaPro 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "USB",
    "profile": "gamesir-sapjoy",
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
      }
    ],
    "products": [
      "novapro"
    ],
    "keywords": "GameSir 盖世小鸡 NovaPro 3537 100E 手柄"
  },
  "gamesir-super-nova": {
    "id": "gamesir-super-nova",
    "label": "盖世小鸡 GameSir Super Nova 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-sapjoy",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "103E",
        "wired_pid": ""
      }
    ],
    "products": [
      "super nova"
    ],
    "keywords": "GameSir 盖世小鸡 Super Nova Tarantula Pro 3537 103E 手柄"
  },
  "gamesir-tarantula-pro": {
    "id": "gamesir-tarantula-pro",
    "label": "盖世小鸡 GameSir Tarantula Pro 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-sapjoy",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1050",
        "wired_pid": ""
      }
    ],
    "products": [
      "tarantula",
      "gamesir"
    ],
    "keywords": "GameSir 盖世小鸡 Tarantula Pro 3537 1050 手柄"
  },
  "eweadn-a5pro": {
    "id": "eweadn-a5pro",
    "label": "前行者 EWEADN A5 Pro 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-a5pro",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0138",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "0136",
        "wired_pid": ""
      }
    ],
    "products": [
      "a5 pro",
      "a5pro"
    ],
    "keywords": "前行者 EWEADN A5 Pro 鼠标 258A 0138 0136"
  },
  "asus-tuf-h3": {
    "id": "asus-tuf-h3",
    "label": "华硕 ASUS TUF Gaming H3 Wireless 耳机",
    "vendor": "华硕 ASUS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "asus-tuf-h3",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1963",
        "wired_pid": ""
      }
    ],
    "products": [
      "tuf gaming h3",
      "tuf h3"
    ],
    "keywords": "ASUS 华硕 TUF Gaming H3 Wireless 0B05 1963 耳机"
  },
  "maono-pd200w": {
    "id": "maono-pd200w",
    "label": "MAONO PD200W 无线麦克风",
    "vendor": "MAONO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "maono-microphone",
    "known_ids": [
      {
        "vid": "352F",
        "pid": "040E",
        "wired_pid": ""
      }
    ],
    "products": [
      "pd200w",
      "maono"
    ],
    "keywords": "MAONO PD200W 352F 040E 麦克风"
  },
  "maono-dgm20w": {
    "id": "maono-dgm20w",
    "label": "MAONO DGM20W 无线麦克风",
    "vendor": "MAONO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "maono-microphone",
    "known_ids": [
      {
        "vid": "352F",
        "pid": "041A",
        "wired_pid": ""
      }
    ],
    "products": [
      "dgm20w",
      "maono"
    ],
    "keywords": "MAONO DGM20W 352F 041A 麦克风"
  },
  "keychron-k5max": {
    "id": "keychron-k5max",
    "label": "渴创 Keychron K5 Max 键盘",
    "vendor": "渴创 Keychron",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-k5max",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0A50",
        "wired_pid": ""
      }
    ],
    "products": [
      "k5 max",
      "keychron"
    ],
    "keywords": "Keychron K5 Max 3434 0A50 键盘"
  },
  "keychron-k10he": {
    "id": "keychron-k10he",
    "label": "渴创 Keychron K10 HE ANSI 键盘",
    "vendor": "渴创 Keychron",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-k10he",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "0EA0",
        "wired_pid": ""
      }
    ],
    "products": [
      "k10 he",
      "keychron"
    ],
    "keywords": "Keychron K10 HE ANSI 3434 0EA0 键盘"
  },
  "rapoo-v700diy": {
    "id": "rapoo-v700diy",
    "label": "雷柏 Rapoo V700DIY 键盘",
    "vendor": "雷柏 Rapoo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rapoo-v700diy-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "4824",
        "wired_pid": ""
      }
    ],
    "products": [
      "v700",
      "rapoo"
    ],
    "keywords": "Rapoo 雷柏 V700DIY 24AE 4824 键盘"
  },
  "dareu-eh925": {
    "id": "dareu-eh925",
    "label": "达尔优 DAREU EH925 耳机",
    "vendor": "达尔优 DAREU",
    "icon": "headset",
    "link": "2.4G",
    "profile": "dareu-eh925-passive",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "2033",
        "wired_pid": ""
      }
    ],
    "products": [
      "eh925",
      "dareu"
    ],
    "keywords": "DAREU 达尔优 EH925 260D 2033 耳机"
  },
  "vgn-siren-v2": {
    "id": "vgn-siren-v2",
    "label": "VGN Siren V2 耳机",
    "vendor": "VGN",
    "icon": "headset",
    "link": "2.4G",
    "profile": "vgn-siren-v2",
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
    "products": [
      "siren v2"
    ],
    "keywords": "VGN Siren V2 391D 0003 0010 耳机"
  },
  "valkyrie-vk-m3-lite-wired": {
    "id": "valkyrie-vk-m3-lite-wired",
    "label": "瓦尔基里 Valkyrie VK M3 Lite 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "USB",
    "profile": "valkyrie-vk-m3-lite-wired",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2E",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m3",
      "valkyrie"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M3 Lite 鼠标（有线） 249A 5C2E"
  },
  "keychron-q6-ultra-8k": {
    "id": "keychron-q6-ultra-8k",
    "label": "渴创 Keychron Q6 Ultra 8K 键盘",
    "vendor": "渴创 Keychron",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-nape",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "1260",
        "wired_pid": ""
      }
    ],
    "products": [
      "q6 ultra"
    ],
    "keywords": "Keychron Q6 Ultra 8K 3434 1260 键盘"
  },
  "togar-t9": {
    "id": "togar-t9",
    "label": "TOGAR T9 键盘",
    "vendor": "TOGAR",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "00FD",
        "wired_pid": ""
      }
    ],
    "products": [
      "togar"
    ],
    "keywords": "TOGAR T9 258A 00FD 键盘"
  },
  "orbital-pathfinder": {
    "id": "orbital-pathfinder",
    "label": "Orbital Pathfinder V1 鼠标",
    "vendor": "Orbital",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "orbital-pathfinder",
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
    "products": [
      "pathfinder",
      "orbital"
    ],
    "keywords": "Orbital Pathfinder V1 1915 0746 0747 鼠标"
  },
  "rawm-mouse": {
    "id": "rawm-mouse",
    "label": "RAWM 接收器鼠标（通用）",
    "vendor": "RAWM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rawm-mouse",
    "known_ids": [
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
    "products": [
      "rawm",
      "hs receiver"
    ],
    "keywords": "RAWM HS Receiver 1915 2346 232A 232B 2335 2336 233B 233C 2347 234B 鼠标"
  },
  "turtle-beach-stealth-pro": {
    "id": "turtle-beach-stealth-pro",
    "label": "乌龟海岸 Turtle Beach Stealth Pro 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "icon": "headset",
    "link": "2.4G",
    "profile": "turtle-beach-stealth-pro",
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
    "products": [
      "stealth pro"
    ],
    "keywords": "乌龟海岸 Turtle Beach Stealth Pro 耳机 10F5 229B 229E"
  },
  "monka-k75": {
    "label": "魔咖 MONKA K75 键盘",
    "vendor": "魔咖 MONKA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "k75"
    ],
    "keywords": "魔咖 MONKA K75 键盘 05AC 024F SONiX",
    "id": "monka-k75"
  },
  "machenike-l8-air": {
    "label": "机械师 MACHENIKE L8 Air 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "iton-l8-air",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0054",
        "wired_pid": "0053"
      }
    ],
    "products": [
      "l8 air"
    ],
    "keywords": "L8 Air ITON 机械师 MACHENIKE 鼠标 369B 0054 0053",
    "id": "machenike-l8-air"
  },
  "sonix-keyboard": {
    "label": "SONiX 方案 2.4G 键盘（RK R75 Pro / 狼蛛 F87ProV2D / AJAZZ MK87PRO 等）",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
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
      }
    ],
    "products": [],
    "keywords": "SONiX RK R75 Pro 狼蛛 F87ProV2D AJAZZ MK87PRO 键盘",
    "id": "sonix-keyboard"
  },
  "razer-basilisk-v3-pro": {
    "label": "雷蛇 Razer Basilisk V3 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00AA",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00AB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷蛇 Razer Basilisk V3 Pro 鼠标 巴塞利斯蛇 1532 00AA 00AB",
    "id": "razer-basilisk-v3-pro"
  },
  "razer-deathadder-v3-pro": {
    "label": "雷蛇 Razer DeathAdder V3 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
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
        "pid": "00C2",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷蛇 Razer DeathAdder V3 Pro 鼠标 炼狱蝰蛇 1532 00B6 00B7 00C2 00C3",
    "id": "razer-deathadder-v3-pro"
  },
  "razer-viper-v3-pro": {
    "label": "雷蛇 Razer Viper V3 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00C0",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00C1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Razer Viper V3 Pro 毒蝰 00C0 00C1 鼠标",
    "id": "razer-viper-v3-pro"
  },
  "razer-viper-v3-pro-se": {
    "label": "雷蛇 Razer Viper V3 Pro SE 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00DE",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00DF",
        "wired_pid": ""
      }
    ],
    "products": [
      "viper v3 pro se"
    ],
    "keywords": "Razer 雷蛇 Viper V3 Pro SE 毒蝰 V3 专业版 SE 1532 00DE 00DF 鼠标",
    "id": "razer-viper-v3-pro-se"
  },
  "ajazz-mk87-screen": {
    "label": "黑爵 AJAZZ MK87 带屏版 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AJAZZ 黑爵 MK87 带屏版 键盘 SONiX",
    "id": "ajazz-mk87-screen"
  },
  "ajazz-mk87-pro": {
    "label": "黑爵 AJAZZ MK87 Pro 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hfd-2g4-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "products": [
      "mk87"
    ],
    "keywords": "AJAZZ 黑爵 MK87 Pro 键盘 0C45 FEFC AULA HFD 2.4G",
    "id": "ajazz-mk87-pro"
  },
  "dark-project-novus": {
    "label": "Dark Project Novus 鼠标",
    "vendor": "Dark Project",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB0A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Dark Project Novus FB0A 鼠标",
    "id": "dark-project-novus"
  },
  "compx-f553": {
    "label": "CompX 公版 2.4G 通用鼠标（F553 接收器）",
    "vendor": "CompX 公版",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F553",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CompX 公版 F553 通用 鼠标",
    "id": "compx-f553"
  },
  "atk-a9-air-plus": {
    "label": "艾泰克 ATK A9 Air+ 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1279",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ATK A9 Air+ 1279 星闪 鼠标",
    "id": "atk-a9-air-plus"
  },
  "pulsar-tenz-wired": {
    "label": "派世 Pulsar XS-1 TenZ 鼠标（有线）",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "USB",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3415",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Pulsar XS-1 TenZ 3415 有线鼠标",
    "id": "pulsar-tenz-wired"
  },
  "hitscan-hyperlight-8k": {
    "label": "Hitscan Hyperlight 鼠标（旧 8K 接收器）",
    "vendor": "Hitscan",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3770",
        "pid": "0300",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Hitscan Hyperlight 0300 8K 接收器 鼠标",
    "id": "hitscan-hyperlight-8k"
  },
  "atk-x1-ultimate": {
    "label": "艾泰克 ATK X1 Ultimate 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1286",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ATK X1 Ultimate 1286 鼠标",
    "id": "atk-x1-ultimate"
  },
  "dark-project-nexus": {
    "label": "Dark Project Nexus 鼠标",
    "vendor": "Dark Project",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F53E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Dark Project Nexus F53E 鼠标",
    "id": "dark-project-nexus"
  },
  "ardor-gaming-alpha": {
    "label": "ARDOR GAMING Alpha 鼠标",
    "vendor": "ARDOR GAMING",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F539",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ARDOR GAMING Alpha F539 鼠标",
    "id": "ardor-gaming-alpha"
  },
  "redragon-m916-pro": {
    "id": "redragon-m916-pro",
    "label": "红龙 Redragon M916 Pro 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F55D",
        "wired_pid": ""
      }
    ],
    "products": [
      "m916 pro"
    ],
    "keywords": "红龙 Redragon M916 Pro 鼠标 红龙 Redragon"
  },
  "redragon-m913": {
    "id": "redragon-m913",
    "label": "红龙 Redragon M913 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F55D",
        "wired_pid": ""
      }
    ],
    "products": [
      "m913"
    ],
    "keywords": "红龙 Redragon M913 鼠标 红龙 Redragon"
  },
  "io-aurora-pro": {
    "label": "IO by Red Square Aurora Pro 鼠标",
    "vendor": "IO by Red Square",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB3F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IO by Red Square Aurora Pro 鼠标 3554 FB3F",
    "id": "io-aurora-pro"
  },
  "kreo-anzu": {
    "label": "Kreo Anzu 鼠标",
    "vendor": "Kreo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB5C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Kreo Anzu FB5C 鼠标",
    "id": "kreo-anzu"
  },
  "monka-f5e4": {
    "label": "魔咖 MONKA 无线鼠标（F5E4 接收器）",
    "vendor": "魔咖 MONKA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5E4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MONKA 魔咖 F5E4 无线鼠标",
    "id": "monka-f5e4"
  },
  "hator-quasar-3-pro": {
    "label": "HATOR Quasar 3 PRO 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3328",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3 PRO 3328 鼠标",
    "id": "hator-quasar-3-pro"
  },
  "akko-fb2a": {
    "label": "艾酷 Akko Pulse01 8K 无线鼠标",
    "vendor": "艾酷 Akko",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB2A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Akko 艾酷 FB2A 8K 无线鼠标",
    "id": "akko-fb2a"
  },
  "hator-quasar-3-ultra": {
    "label": "HATOR Quasar 3 Ultra 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0CEC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3 Ultra 0CEC 鼠标",
    "id": "hator-quasar-3-ultra"
  },
  "hator-quasar-3-ultima": {
    "label": "HATOR Quasar 3 Ultima 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3319",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3 Ultima 3319 鼠标",
    "id": "hator-quasar-3-ultima"
  },
  "atk-dragonfly-a9-nb-ultra": {
    "label": "艾泰克 ATK 蜻蜓 A9 NB Ultra 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11F4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ATK Dragonfly A9 NB Ultra 11F4 蜻蜓 鼠标",
    "id": "atk-dragonfly-a9-nb-ultra"
  },
  "delux-fb23": {
    "label": "多彩 DELUX 1K 无线鼠标（FB23 接收器）",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB23",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "DELUX 多彩 FB23 无线鼠标",
    "id": "delux-fb23"
  },
  "hator-pulsar-3-ultra": {
    "label": "HATOR Pulsar 3 Ultra 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3901",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Pulsar 3 Ultra 3901 鼠标",
    "id": "hator-pulsar-3-ultra"
  },
  "hator-pulsar-3-pro": {
    "label": "HATOR Pulsar 3 PRO 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3904",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Pulsar 3 PRO 3904 鼠标",
    "id": "hator-pulsar-3-pro"
  },
  "hator-quasar-3wl": {
    "label": "HATOR Quasar 3WL 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0CF0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3WL 0CF0 鼠标",
    "id": "hator-quasar-3wl"
  },
  "dareu-cm610max": {
    "label": "达尔优 DAREU CM610 MAX 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1156",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "DAREU 达尔优 CM610 MAX 1156 鼠标",
    "id": "dareu-cm610max"
  },
  "dareu-a950-pro": {
    "label": "达尔优 DAREU A950 PRO 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1115",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "DAREU 达尔优 A950 PRO 1115 鼠标",
    "id": "dareu-a950-pro"
  },
  "dareu-ae6-v2": {
    "label": "达尔优 DAREU AE6 V2 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1261",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "DAREU 达尔优 AE6 V2 1261 鼠标",
    "id": "dareu-ae6-v2"
  },
  "mpanda-4k": {
    "id": "mpanda-4k",
    "label": "玄熊猫 MpandaMouse 4K 鼠标",
    "vendor": "玄熊猫 MpandaMouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5AC",
        "wired_pid": ""
      }
    ],
    "products": [
      "mpanda 4k"
    ],
    "keywords": "玄熊猫 MpandaMouse 4K 鼠标 MpandaMouse 4K 3554 F5AC"
  },
  "mpanda-ultra-4k": {
    "id": "mpanda-ultra-4k",
    "label": "玄熊猫 MpandaMouse Ultra 4K 鼠标",
    "vendor": "玄熊猫 MpandaMouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5AC",
        "wired_pid": ""
      }
    ],
    "products": [
      "ultra 4k"
    ],
    "keywords": "玄熊猫 MpandaMouse Ultra 4K 鼠标 MpandaMouse Ultra 4K 3554 F5AC"
  },
  "compx-f53c": {
    "label": "CompX 公版 2.4G 通用鼠标（F53C 接收器）",
    "vendor": "CompX 公版",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F53C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CompX 公版 F53C 通用 鼠标",
    "id": "compx-f53c"
  },
  "ajazz-aj179-v2": {
    "label": "黑爵 AJAZZ AJ179 V2 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F514",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AJAZZ 黑爵 AJ179 V2 F514 鼠标",
    "id": "ajazz-aj179-v2"
  },
  "zenith-pro-compx": {
    "label": "Zenith Pro 鼠标（有线）",
    "vendor": "Zenith",
    "icon": "mouse",
    "link": "USB",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1143",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Zenith Pro 1143 有线鼠标",
    "id": "zenith-pro-compx"
  },
  "endorfy-liv-plus": {
    "label": "ENDORFY LIV Plus Wireless 鼠标",
    "vendor": "ENDORFY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3299",
        "pid": "00A7",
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
      }
    ],
    "products": [],
    "keywords": "ENDORFY LIV Plus Wireless 00A7 00AE 00A6 鼠标",
    "id": "endorfy-liv-plus"
  },
  "corsair-sabre-v2-pro": {
    "label": "海盗船 Corsair Sabre V2 Pro 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B2A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Corsair Sabre V2 Pro 海盗船 2B2A 鼠标",
    "id": "corsair-sabre-v2-pro"
  },
  "corsair-sabre-v2-pro-mg": {
    "label": "海盗船 Corsair Sabre V2 Pro MG 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B34",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Corsair Sabre V2 Pro MG 2B34 鼠标",
    "id": "corsair-sabre-v2-pro-mg"
  },
  "vxe-r1-pro": {
    "label": "威界 VXE R1 Pro 鼠标",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1272",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VXE R1 Pro 1272 鼠标",
    "id": "vxe-r1-pro"
  },
  "cherry-xtrfy-0330": {
    "label": "樱桃 CHERRY XTRFY 无线鼠标（0330 接收器）",
    "vendor": "樱桃 CHERRY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "0330",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CHERRY XTRFY 樱桃 0330 无线鼠标",
    "id": "cherry-xtrfy-0330"
  },
  "vgn-f50b": {
    "label": "VGN 蜻蜓 F1 无线鼠标（F50B 接收器）",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F50B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN F50B 接收器 鼠标",
    "id": "vgn-f50b"
  },
  "vgn-ufo-pro": {
    "label": "VGN UFO Pro 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB4A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN UFO Pro FB4A 鼠标",
    "id": "vgn-ufo-pro"
  },
  "vgn-ufo-ultra": {
    "label": "VGN UFO Ultra 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB4B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN UFO Ultra FB4B 鼠标",
    "id": "vgn-ufo-ultra"
  },
  "vgn-y2-master": {
    "label": "VGN Y2 Master 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB52",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN Y2 Master FB52 鼠标",
    "id": "vgn-y2-master"
  },
  "vgn-y2-pro-max": {
    "label": "VGN Y2 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB54",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN Y2 Pro Max FB54 鼠标",
    "id": "vgn-y2-pro-max"
  },
  "vgn-fb58": {
    "label": "VGN 蜻蜓 3 Master 鼠标（FB58 接收器）",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB58",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN FB58 接收器 鼠标",
    "id": "vgn-fb58"
  },
  "vgn-dragonfly-f2-mastergt": {
    "label": "VGN 蜻蜓 F2 MasterGT 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "102D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F2 MasterGT 102D 鼠标",
    "id": "vgn-dragonfly-f2-mastergt"
  },
  "vgn-dragonfly-3-mini-se-plus": {
    "label": "VGN 蜻蜓 3 MINI SE+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1039",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly 3 MINI SE+ 1039 鼠标",
    "id": "vgn-dragonfly-3-mini-se-plus"
  },
  "vgn-1a05": {
    "label": "VGN 蜻蜓 3 Master 鼠标（1A05 接收器）",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A05",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 1A05 接收器 鼠标",
    "id": "vgn-1a05"
  },
  "vgn-dragonfly-3-mastergt": {
    "label": "VGN 蜻蜓 3 MasterGT 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A1A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly 3 MasterGT 1A1A 鼠标",
    "id": "vgn-dragonfly-3-mastergt"
  },
  "vgn-dragonfly-y2-v2-mastergt": {
    "label": "VGN 蜻蜓 Y2 V2 MasterGT 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A2F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly Y2 V2 MasterGT 1A2F 鼠标",
    "id": "vgn-dragonfly-y2-v2-mastergt"
  },
  "vgn-dragonfly-f2-turbo": {
    "label": "VGN 蜻蜓 F2 Turbo 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A30",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F2 Turbo 1A30 鼠标",
    "id": "vgn-dragonfly-f2-turbo"
  },
  "vgn-dragonfly-f2-turbo-plus": {
    "label": "VGN 蜻蜓 F2 Turbo+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A31",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F2 Turbo+ 1A31 鼠标",
    "id": "vgn-dragonfly-f2-turbo-plus"
  },
  "vgn-dragonfly-f1-v2-se-plus": {
    "label": "VGN 蜻蜓 F1 V2 SE+ 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A32",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F1 V2 SE+ 1A32 鼠标",
    "id": "vgn-dragonfly-f1-v2-se-plus"
  },
  "pwnage-symm-3": {
    "label": "PWNage Symm 3 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "2012",
        "wired_pid": "2011"
      }
    ],
    "products": [],
    "keywords": "PWNage Symm 3 2011 2012 鼠标",
    "id": "pwnage-symm-3"
  },
  "pulsar-link-2": {
    "label": "派世 Pulsar LINK 2 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5504",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Pulsar LINK 2 5504 鼠标",
    "id": "pulsar-link-2"
  },
  "endorfy-liv": {
    "label": "ENDORFY LIV Wireless 鼠标",
    "vendor": "ENDORFY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00B0",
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
      }
    ],
    "products": [],
    "keywords": "ENDORFY LIV Wireless 00B0 00B1 00B2 鼠标",
    "id": "endorfy-liv"
  },
  "hator-quasar-3ul": {
    "label": "HATOR Quasar 3UL 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3308",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3UL 3308 鼠标",
    "id": "hator-quasar-3ul"
  },
  "teevo-terra-pro": {
    "label": "Teevo Terra Pro 鼠标",
    "vendor": "Teevo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F520",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Teevo Terra Pro F520 鼠标",
    "id": "teevo-terra-pro"
  },
  "stellar-3608": {
    "label": "Stellar 无线鼠标（3608 接收器）",
    "vendor": "Stellar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3608",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Stellar 3608 接收器 无线鼠标",
    "id": "stellar-3608"
  },
  "vgn-dragonfly-y2-v2-pro": {
    "label": "VGN 蜻蜓 Y2 V2 Pro 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A09",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly Y2 V2 Pro 1A09 鼠标",
    "id": "vgn-dragonfly-y2-v2-pro"
  },
  "vgn-dragonfly-y2-v2-plus": {
    "label": "VGN 蜻蜓 Y2 V2 Plus 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A0A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly Y2 V2 Plus 1A0A 鼠标",
    "id": "vgn-dragonfly-y2-v2-plus"
  },
  "vgn-dragonfly-f1-v2-pro": {
    "label": "VGN 蜻蜓 F1 V2 Pro 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A14",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F1 V2 Pro 1A14 鼠标",
    "id": "vgn-dragonfly-f1-v2-pro"
  },
  "vgn-f1-v2-se": {
    "label": "VGN 蜻蜓 F1 V2 SE 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A16",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly F1 V2 SE 1A16 鼠标",
    "id": "vgn-f1-v2-se"
  },
  "philips-evnia-spk9418": {
    "label": "飞利浦 Philips Evnia SPK9418 鼠标",
    "vendor": "飞利浦 Philips",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-hub-yongjiaxin",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "2012",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Philips 飞利浦 Evnia SPK9418 2012 鼠标",
    "id": "philips-evnia-spk9418"
  },
  "gamesir-t3xs": {
    "label": "盖世小鸡 GameSir T3XS 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-ff7a",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "105A",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "10BE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GameSir 盖世小鸡 T3XS 105A 10BE 手柄",
    "id": "gamesir-t3xs"
  },
  "gamesir-nova-ff7a": {
    "label": "盖世小鸡 GameSir Nova 手柄（1040 接收器）",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-ff7a",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1040",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GameSir 盖世小鸡 Nova 1040 接收器 手柄",
    "id": "gamesir-nova-ff7a"
  },
  "eweadn-x98-touch": {
    "label": "前行者 EWEADN X98 (1K) Touch 键盘",
    "vendor": "前行者 EWEADN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0233",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EWEADN 前行者 X98 1K Touch 0233 键盘",
    "id": "eweadn-x98-touch"
  },
  "hator-hellyberry-hk75wl": {
    "label": "HATOR HELLYBERRY HK75WL 键盘",
    "vendor": "HATOR",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "A006",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR HELLYBERRY HK75WL A006 键盘",
    "id": "hator-hellyberry-hk75wl"
  },
  "hator-379a-a002": {
    "label": "HATOR 2.4G 无线键盘（A002）",
    "vendor": "HATOR",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "A002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR 379A A002 2.4G 无线键盘",
    "id": "hator-379a-a002"
  },
  "hator-379a-a009": {
    "label": "HATOR 2.4G 无线键盘（A009）",
    "vendor": "HATOR",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "A009",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR 379A A009 2.4G 无线键盘",
    "id": "hator-379a-a009"
  },
  "royal-kludge-rk987": {
    "label": "Royal Kludge RK987 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "005B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK987 005B 有线键盘",
    "id": "royal-kludge-rk987"
  },
  "royal-kludge-r65": {
    "label": "Royal Kludge RK R65 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "014A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R65 014A 有线键盘",
    "id": "royal-kludge-r65"
  },
  "royal-kludge-m87-wired": {
    "label": "Royal Kludge RK M87 有线键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "01A2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK M87 01A2 有线键盘",
    "id": "royal-kludge-m87-wired"
  },
  "vgn-v98pro-v3-wired": {
    "label": "VGN V98Pro V3 有线键盘",
    "vendor": "VGN",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "024E",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "027E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN V98Pro V3 024E 027E 有线键盘",
    "id": "vgn-v98pro-v3-wired"
  },
  "vgn-v87-v2-wired": {
    "label": "VGN V87 V2 有线键盘",
    "vendor": "VGN",
    "icon": "keyboard",
    "link": "USB",
    "profile": "bytech-wired",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "026A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN V87 V2 026A 有线键盘",
    "id": "vgn-v87-v2-wired"
  },
  "razer-blackshark-v2-hyperspeed": {
    "label": "雷蛇 Razer BlackShark V2 HyperSpeed 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-hyperspeed",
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
    "products": [
      "v2 hyperspeed",
      "blackshark v2 hyperspeed"
    ],
    "keywords": "雷蛇 Razer BlackShark V2 HyperSpeed 耳机 黑鲨 1532 0565 056E",
    "id": "razer-blackshark-v2-hyperspeed"
  },
  "razer-nari-ultimate": {
    "label": "雷蛇 Razer Nari Ultimate 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-avnera-headset",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "051A",
        "wired_pid": ""
      }
    ],
    "products": [
      "nari ultimate"
    ],
    "keywords": "Razer 雷蛇 Nari Ultimate 051A 耳机",
    "id": "razer-nari-ultimate"
  },
  "razer-nari": {
    "label": "雷蛇 Razer Nari 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-avnera-headset",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "051C",
        "wired_pid": ""
      }
    ],
    "products": [
      "nari"
    ],
    "keywords": "Razer 雷蛇 Nari 051C 耳机",
    "id": "razer-nari"
  },
  "razer-blackshark-v3-pro-xbox": {
    "label": "雷蛇 Razer BlackShark V3 Pro for Xbox 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0A4E",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A55",
        "wired_pid": ""
      }
    ],
    "products": [
      "v3 pro for xbox"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 Pro for Xbox 耳机 黑鲨 1532 0A4E 0A55",
    "id": "razer-blackshark-v3-pro-xbox"
  },
  "razer-blackshark-v3-pro-ps": {
    "label": "雷蛇 Razer BlackShark V3 Pro for PlayStation 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "101B",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "101C",
        "wired_pid": ""
      }
    ],
    "products": [
      "v3 pro for playstation"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 Pro for PlayStation 耳机 黑鲨 1532 101B 101C",
    "id": "razer-blackshark-v3-pro-ps"
  },
  "razer-blackshark-v3-xbox": {
    "label": "雷蛇 Razer BlackShark V3 for Xbox 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0A51",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "0A58",
        "wired_pid": ""
      }
    ],
    "products": [
      "v3 for xbox"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 for Xbox 耳机 黑鲨 1532 0A51 0A58",
    "id": "razer-blackshark-v3-xbox"
  },
  "razer-blackshark-v3-ps": {
    "label": "雷蛇 Razer BlackShark V3 for PlayStation 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
    "known_ids": [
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
    "products": [
      "v3 for playstation"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 for PlayStation 耳机 黑鲨 1532 101E",
    "id": "razer-blackshark-v3-ps"
  },
  "razer-blackshark-v3x": {
    "label": "雷蛇 Razer BlackShark V3 X 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3x",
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
    "products": [
      "v3 x"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 X 耳机 黑鲨 1532 057D 057C 0A5B 1021",
    "id": "razer-blackshark-v3x"
  },
  "razer-kraken-v4-pro": {
    "label": "雷蛇 Razer Kraken V4 Pro 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-kraken-v4",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0568",
        "wired_pid": ""
      }
    ],
    "products": [
      "kraken v4 pro"
    ],
    "keywords": "雷蛇 Razer Kraken V4 Pro 耳机 北海巨妖 1532 0568",
    "id": "razer-kraken-v4-pro"
  },
  "razer-kraken-kitty-v3-pro": {
    "label": "雷蛇 Razer Kraken Kitty V3 Pro 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-kraken-v4",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0588",
        "wired_pid": ""
      }
    ],
    "products": [
      "kitty v3 pro"
    ],
    "keywords": "雷蛇 Razer Kraken Kitty V3 Pro 耳机 北海巨妖 1532 0588",
    "id": "razer-kraken-kitty-v3-pro"
  },
  "razer-viper-v4-pro": {
    "label": "雷蛇 Razer Viper V4 Pro 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "00E5",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "00E6",
        "wired_pid": ""
      }
    ],
    "products": [
      "viper v4 pro"
    ],
    "keywords": "Razer 雷蛇 Viper V4 Pro 毒蝰 00E5 00E6 鼠标",
    "id": "razer-viper-v4-pro"
  },
  "hecate-g5m-pro-dual8k": {
    "label": "漫步者 HECATE G5M PRO Dual 8K 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hecate-g5m-pro-dual8k",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D3F9",
        "wired_pid": "D3F8"
      }
    ],
    "products": [
      "g5m pro dual",
      "d3f9"
    ],
    "keywords": "HECATE 漫步者 G5M PRO Dual 8K D3F9 D3F8 鼠标",
    "id": "hecate-g5m-pro-dual8k"
  },
  "aula-f87-pro-v2c": {
    "id": "aula-f87-pro-v2c",
    "label": "狼蛛 AULA F87 Pro V2 C 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hfd-2g4-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "products": [
      "f87pro",
      "f87 pro v2"
    ],
    "keywords": "狼蛛 AULA F87 Pro V2 C 键盘 狼蛛 AULA"
  },
  "aula-mini60he-max": {
    "id": "aula-mini60he-max",
    "label": "狼蛛 AULA MINI60HE MAX 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hfd-2g4-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "products": [
      "mini60he",
      "mini60"
    ],
    "keywords": "狼蛛 AULA MINI60HE MAX 键盘 狼蛛 AULA"
  },
  "aula-nova98": {
    "id": "aula-nova98",
    "label": "狼蛛 AULA NOVA98 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hfd-2g4-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "products": [
      "nova98"
    ],
    "keywords": "狼蛛 AULA NOVA98 键盘 狼蛛 AULA"
  },
  "langtu-t87-ultra": {
    "id": "langtu-t87-ultra",
    "label": "狼途 LANGTU T87 Ultra 键盘",
    "vendor": "狼途 Langtu",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hfd-2g4-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFC",
        "wired_pid": ""
      }
    ],
    "products": [
      "t87 ultra",
      "t87ultra"
    ],
    "keywords": "狼途 LANGTU T87 Ultra 键盘 狼蛛 AULA"
  },
  "gamebooster-gb-wm18w": {
    "label": "GAMEBOOSTER GB-WM18W 鼠标",
    "vendor": "GAMEBOOSTER",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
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
      }
    ],
    "products": [
      "gamebooster",
      "gb-wm18w",
      "g75"
    ],
    "keywords": "GAMEBOOSTER GB-WM18W 36A4 B6A4 4000 4001 鼠标",
    "id": "gamebooster-gb-wm18w"
  },
  "furycube-g11": {
    "label": "FURYCUBE G11 鼠标",
    "vendor": "FURYCUBE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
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
    "products": [
      "furycube",
      "g11"
    ],
    "keywords": "FURYCUBE G11 B832 0010 0011 鼠标",
    "id": "furycube-g11"
  },
  "fantech-kanata-wg9rd": {
    "label": "Fantech KANATA Wireless WG9RD 鼠标",
    "vendor": "Fantech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "40A1",
        "wired_pid": ""
      }
    ],
    "products": [
      "kanata",
      "wg9rd"
    ],
    "keywords": "Fantech KANATA WG9RD B6A4 40A1 鼠标",
    "id": "fantech-kanata-wg9rd"
  },
  "eweadn-g2-se": {
    "label": "前行者 EWEADN G2 SE 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "4091",
        "wired_pid": ""
      }
    ],
    "products": [
      "g2 se"
    ],
    "keywords": "EWEADN 前行者 G2 SE B6A4 4091 鼠标",
    "id": "eweadn-g2-se"
  },
  "sxs-w909": {
    "id": "sxs-w909",
    "label": "SXS W909 鼠标",
    "vendor": "SXS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "4100",
        "wired_pid": ""
      }
    ],
    "products": [
      "w909"
    ],
    "keywords": "SXS W909 鼠标 SXS"
  },
  "sxs-w908": {
    "id": "sxs-w908",
    "label": "SXS W908 鼠标",
    "vendor": "SXS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "4100",
        "wired_pid": ""
      }
    ],
    "products": [
      "w908"
    ],
    "keywords": "SXS W908 鼠标 SXS"
  },
  "gamebooster-gpw-ii": {
    "id": "gamebooster-gpw-ii",
    "label": "GAMEBOOSTER GPW-II 鼠标",
    "vendor": "GAMEBOOSTER",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "36A4",
        "pid": "4081",
        "wired_pid": ""
      }
    ],
    "products": [
      "gpw-ii"
    ],
    "keywords": "GAMEBOOSTER GPW-II 鼠标 GAMEBOOSTER"
  },
  "gamebooster-ega-m15": {
    "id": "gamebooster-ega-m15",
    "label": "GAMEBOOSTER EGA M15 鼠标",
    "vendor": "GAMEBOOSTER",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gamebooster-gb",
    "known_ids": [
      {
        "vid": "36A4",
        "pid": "4080",
        "wired_pid": ""
      }
    ],
    "products": [
      "ega m15"
    ],
    "keywords": "GAMEBOOSTER EGA M15 鼠标 GAMEBOOSTER"
  },
  "scuf-nemesis-pro": {
    "id": "scuf-nemesis-pro",
    "label": "SCUF Nemesis Pro 手柄",
    "vendor": "SCUF",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "scuf-blitzwave",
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
    "products": [
      "nemesis pro"
    ],
    "keywords": "SCUF Nemesis Pro 手柄 SCUF"
  },
  "scuf-nemesis-pro-8k": {
    "id": "scuf-nemesis-pro-8k",
    "label": "SCUF Nemesis Pro 8K 手柄",
    "vendor": "SCUF",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "scuf-blitzwave",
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
    "products": [
      "nemesis pro 8k"
    ],
    "keywords": "SCUF Nemesis Pro 8K 手柄 SCUF"
  },
  "akko-r87": {
    "id": "akko-r87",
    "label": "艾酷 Akko R87 键盘",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "akko-hfd-receiver",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "products": [
      "r87"
    ],
    "keywords": "艾酷 Akko R87 键盘 艾酷 Akko"
  },
  "akko-r100": {
    "id": "akko-r100",
    "label": "艾酷 Akko R100 键盘",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "akko-hfd-receiver",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "products": [
      "r100"
    ],
    "keywords": "艾酷 Akko R100 键盘 艾酷 Akko"
  },
  "royalaxe-y98": {
    "id": "royalaxe-y98",
    "label": "御斧 ROYALAXE Y98 键盘",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "akko-hfd-receiver",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "products": [
      "y98"
    ],
    "keywords": "御斧 ROYALAXE Y98 键盘 艾酷 Akko"
  },
  "akko-royalaxe-2g4-kb": {
    "id": "akko-royalaxe-2g4-kb",
    "label": "艾酷 Akko / 御斧 ROYALAXE 2.4G 键盘（25A7:2420 接收器）",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "akko-hfd-receiver",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "products": [
      "2.4g wireless device"
    ],
    "keywords": "艾酷 Akko 御斧 ROYALAXE 2.4G 键盘 接收器 25A7 2420"
  },
  "xiaomi-mi-mouse-4-pro": {
    "label": "小米 Xiaomi Mi Mouse 4 Pro 鼠标",
    "vendor": "小米 Xiaomi",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "xiaomi-mouse4-pro",
    "known_ids": [
      {
        "vid": "2717",
        "pid": "50FC",
        "wired_pid": ""
      }
    ],
    "products": [
      "mi mouse 4 pro",
      "mouse 4 pro"
    ],
    "keywords": "Xiaomi 小米 Mi Mouse 4 Pro 50FC 鼠标",
    "id": "xiaomi-mi-mouse-4-pro"
  },
  "atk-x1-nearlink": {
    "label": "艾泰克 ATK X1 NearLink 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-nearlink-evision",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "108C",
        "wired_pid": ""
      }
    ],
    "products": [
      "x1 nearlink"
    ],
    "keywords": "ATK 艾泰克 X1 NearLink EVISION 108C 鼠标",
    "id": "atk-x1-nearlink"
  },
  "atk-f1-nearlink": {
    "label": "艾泰克 ATK F1 NearLink 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-nearlink-evision",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1179",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 nearlink"
    ],
    "keywords": "ATK 艾泰克 F1 NearLink EVISION 1179 鼠标",
    "id": "atk-f1-nearlink"
  },
  "atk-x1-nearlink-wired": {
    "label": "艾泰克 ATK X1 NearLink 鼠标（有线）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "USB",
    "profile": "atk-nearlink-evision",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "108B",
        "wired_pid": ""
      }
    ],
    "products": [
      "x1 nearlink"
    ],
    "keywords": "ATK 艾泰克 X1 NearLink EVISION 108B 有线鼠标",
    "id": "atk-x1-nearlink-wired"
  },
  "atk-f1-nearlink-wired": {
    "label": "艾泰克 ATK F1 NearLink 鼠标（有线）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "USB",
    "profile": "atk-nearlink-evision",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1156",
        "wired_pid": ""
      }
    ],
    "products": [
      "f1 nearlink"
    ],
    "keywords": "ATK 艾泰克 F1 NearLink EVISION 1156 有线鼠标",
    "id": "atk-f1-nearlink-wired"
  },
  "atk-a9-ultimate-nearlink-wired": {
    "label": "艾泰克 ATK A9 Ultimate NearLink 鼠标（有线）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "USB",
    "profile": "atk-nearlink-evision",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11B5",
        "wired_pid": ""
      }
    ],
    "products": [
      "a9 ultimate"
    ],
    "keywords": "ATK 艾泰克 A9 Ultimate NearLink EVISION 11B5 有线鼠标",
    "id": "atk-a9-ultimate-nearlink-wired"
  },
  "zhuaudio-zg4": {
    "id": "zhuaudio-zg4",
    "label": "竹林鸟 ZhuAudio ZG4 耳机",
    "vendor": "竹林鸟 ZhuAudio",
    "icon": "headset",
    "link": "2.4G",
    "profile": "zhuaudio-dailing",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "5055",
        "wired_pid": ""
      }
    ],
    "products": [
      "zgaudio",
      "zg4"
    ],
    "keywords": "竹林鸟 ZhuAudio ZG4 耳机 竹林鸟 ZhuAudio"
  },
  "dailing-g3": {
    "id": "dailing-g3",
    "label": "戴灵 DaiLing G3 耳机",
    "vendor": "戴灵 DaiLing",
    "icon": "headset",
    "link": "2.4G",
    "profile": "zhuaudio-dailing",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "5055",
        "wired_pid": ""
      }
    ],
    "products": [
      "dailing",
      "g3"
    ],
    "keywords": "戴灵 DaiLing G3 耳机 竹林鸟 ZhuAudio 3654 5055"
  },
  "dailing-g4": {
    "id": "dailing-g4",
    "label": "戴灵 DaiLing G4 耳机",
    "vendor": "戴灵 DaiLing",
    "icon": "headset",
    "link": "2.4G",
    "profile": "dailing-g4",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "4255",
        "wired_pid": ""
      }
    ],
    "products": [
      "dailing",
      "g4"
    ],
    "keywords": "戴灵 DaiLing G4 耳机 3654 4255"
  },
  "durgod-k330w": {
    "label": "杜伽 DURGOD K330W 键盘",
    "vendor": "杜伽 DURGOD",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "durgod-k330w-passive",
    "known_ids": [
      {
        "vid": "2F68",
        "pid": "8041",
        "wired_pid": ""
      }
    ],
    "products": [
      "k330w"
    ],
    "keywords": "DURGOD 杜伽 K330W Infinite Link 8041 键盘",
    "id": "durgod-k330w"
  },
  "rog-raikiri-2": {
    "label": "华硕 ROG Raikiri II 雷切 2 手柄",
    "vendor": "华硕 ROG",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "rog-raikiri-2",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1C92",
        "wired_pid": ""
      }
    ],
    "products": [
      "raikiri ii"
    ],
    "keywords": "华硕 ROG Raikiri II 雷切 2 手柄 Raikiri II 雷切 II 雷切 2 Xbox 无线手柄 0B05 1C92",
    "id": "rog-raikiri-2"
  },
  "turtle-beach-stealth600": {
    "label": "乌龟海岸 Turtle Beach Stealth 600 Gen 3 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "icon": "headset",
    "link": "2.4G",
    "profile": "turtle-beach-stealth600",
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
    "products": [
      "stealth 600"
    ],
    "keywords": "Turtle Beach 乌龟海岸 Stealth 600 Gen 3 600X 600P 600PC 10F5 耳机",
    "id": "turtle-beach-stealth600"
  },
  "cosmic-byte-aether": {
    "label": "Cosmic Byte Aether 鼠标",
    "vendor": "Cosmic Byte",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "cosmic-byte-orbit",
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
    "products": [
      "aether"
    ],
    "keywords": "Cosmic Byte Aether Orbit 248A 5B4A 5B49 鼠标",
    "id": "cosmic-byte-aether"
  },
  "io-graphite-2-pro": {
    "label": "IO by Red Square Graphite 2 Pro Wireless 耳机",
    "vendor": "IO by Red Square",
    "icon": "headset",
    "link": "2.4G",
    "profile": "io-graphite-2-pro",
    "known_ids": [
      {
        "vid": "4C4A",
        "pid": "4155",
        "wired_pid": ""
      }
    ],
    "products": [
      "graphite 2 pro"
    ],
    "keywords": "IO by Red Square Graphite 2 Pro Wireless 4C4A 4155 耳机",
    "id": "io-graphite-2-pro"
  },
  "aula-g7-pro": {
    "label": "狼蛛 AULA G7 Pro 耳机",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "io-graphite-2-pro",
    "known_ids": [
      {
        "vid": "4C4A",
        "pid": "4155",
        "wired_pid": ""
      }
    ],
    "products": [
      "aula-g7pro"
    ],
    "keywords": "狼蛛 AULA G7 Pro G7Pro 4C4A 4155 耳机 不支持电量",
    "id": "aula-g7-pro"
  },
  "pulsar-es-xlite": {
    "id": "pulsar-es-xlite",
    "label": "派世 Pulsar eS Xlite 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-es",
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
      }
    ],
    "products": [
      "es xlite"
    ],
    "keywords": "派世 Pulsar eS Xlite 鼠标 派世 Pulsar"
  },
  "pulsar-es-x2": {
    "id": "pulsar-es-x2",
    "label": "派世 Pulsar eS X2 鼠标",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-es",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "5602",
        "wired_pid": ""
      },
      {
        "vid": "3710",
        "pid": "9605",
        "wired_pid": ""
      }
    ],
    "products": [
      "es x2"
    ],
    "keywords": "派世 Pulsar eS X2 鼠标 派世 Pulsar"
  },
  "pmo-moon75": {
    "label": "PMO Moon75 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "pmo-rdr-keyboard",
    "known_ids": [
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
    "products": [
      "moon75"
    ],
    "keywords": "PMO Moon75 键盘 WOB / PMO 36B0 2003 2018",
    "id": "pmo-moon75"
  },
  "mchose-k99-v3": {
    "label": "迈从 MCHOSE K99 V3 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-glw-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "3033",
        "wired_pid": ""
      }
    ],
    "products": [
      "k99 v3",
      "k99v3"
    ],
    "keywords": "MCHOSE 迈从 K99 V3 3033 键盘",
    "id": "mchose-k99-v3"
  },
  "mchose-k87s": {
    "label": "迈从 MCHOSE K87S 2.4G 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-glw-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "3033",
        "wired_pid": ""
      }
    ],
    "products": [
      "k87s"
    ],
    "keywords": "MCHOSE 迈从 K87S 3033 键盘",
    "id": "mchose-k87s"
  },
  "razer-blackshark-v3-pro": {
    "id": "razer-blackshark-v3-pro",
    "label": "雷蛇 Razer BlackShark V3 Pro 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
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
      }
    ],
    "products": [
      "v3 pro"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 Pro 耳机 黑鲨 1532 0576 0577"
  },
  "razer-blackshark-v3": {
    "id": "razer-blackshark-v3",
    "label": "雷蛇 Razer BlackShark V3 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-blackshark-v3",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0579",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "057A",
        "wired_pid": ""
      }
    ],
    "products": [
      "blackshark v3"
    ],
    "keywords": "雷蛇 Razer BlackShark V3 耳机 黑鲨 1532 0579 057A"
  },
  "pmo-aurora-80": {
    "id": "pmo-aurora-80",
    "label": "PMO / WOBKEY Aurora 80 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "pmo-rdr-keyboard",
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
      }
    ],
    "products": [
      "aurora 80"
    ],
    "keywords": "PMO / WOBKEY Aurora 80 键盘 WOB / PMO 36B0 3002 3004"
  },
  "pmo-p75": {
    "id": "pmo-p75",
    "label": "PMO P75 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "pmo-rdr-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3002",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "302B",
        "wired_pid": ""
      }
    ],
    "products": [
      "pmo p75"
    ],
    "keywords": "PMO P75 键盘 WOB / PMO 36B0 3002 302B"
  },
  "pmo-wave-75": {
    "id": "pmo-wave-75",
    "label": "PMO Wave 75 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "pmo-rdr-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3002",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3009",
        "wired_pid": ""
      }
    ],
    "products": [
      "wave 75"
    ],
    "keywords": "PMO Wave 75 键盘 WOB / PMO 36B0 3002 3009"
  },
  "pmo-80": {
    "id": "pmo-80",
    "label": "PMO 80 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "pmo-rdr-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3002",
        "wired_pid": ""
      },
      {
        "vid": "36B0",
        "pid": "3012",
        "wired_pid": ""
      }
    ],
    "products": [
      "pmo 80"
    ],
    "keywords": "PMO 80 键盘 WOB / PMO 36B0 3002 3012"
  },
  "powercolor-alphyn-am10": {
    "label": "撼讯 PowerColor ALPHYN AM10 鼠标",
    "vendor": "撼讯 PowerColor",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "powercolor-am10",
    "known_ids": [
      {
        "vid": "2DBF",
        "pid": "5036",
        "wired_pid": ""
      }
    ],
    "products": [
      "alphyn",
      "am10"
    ],
    "keywords": "PowerColor 撼讯 ALPHYN AM10 5036 鼠标",
    "id": "powercolor-alphyn-am10"
  },
  "sony-inzone-mouse-a": {
    "label": "索尼 Sony INZONE Mouse-A 鼠标",
    "vendor": "索尼 Sony",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sony-inzone-mouse-a",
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
    "products": [
      "inzone mouse-a",
      "mse-g500"
    ],
    "keywords": "Sony 索尼 INZONE Mouse-A MSE-G500 0FAE 0FAF 鼠标",
    "id": "sony-inzone-mouse-a"
  },
  "hyperx-haste2-s": {
    "label": "极度未知 HyperX Pulsefire Haste 2 S 鼠标",
    "vendor": "极度未知 HyperX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hyperx-haste2-s",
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
    "products": [
      "pulsefire haste 2 s",
      "haste 2 s"
    ],
    "keywords": "HyperX 极度未知 Pulsefire Haste 2 S 0BB8 0AB8 鼠标",
    "id": "hyperx-haste2-s"
  },
  "corsair-vanguard-96-wireless": {
    "id": "corsair-vanguard-96-wireless",
    "label": "海盗船 Corsair VANGUARD 96 Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-slipstream-v2",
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
      }
    ],
    "products": [
      "vanguard 96"
    ],
    "keywords": "海盗船 Corsair VANGUARD 96 Wireless 键盘 海盗船 Corsair"
  },
  "corsair-vanguard-99-air-wireless": {
    "id": "corsair-vanguard-99-air-wireless",
    "label": "海盗船 Corsair VANGUARD 99 AIR Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-slipstream-v2",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B1B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B21",
        "wired_pid": ""
      }
    ],
    "products": [
      "vanguard 99"
    ],
    "keywords": "海盗船 Corsair VANGUARD 99 AIR Wireless 键盘 海盗船 Corsair"
  },
  "corsair-nightsword-v2-wireless": {
    "id": "corsair-nightsword-v2-wireless",
    "label": "海盗船 Corsair NIGHTSWORD V2 Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-slipstream-v2",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B1B",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B1C",
        "wired_pid": ""
      }
    ],
    "products": [
      "nightsword v2"
    ],
    "keywords": "海盗船 Corsair NIGHTSWORD V2 Wireless 鼠标 1B1C 2B1B 2B1C"
  },
  "ajazz-ak820-pro-qmk": {
    "label": "黑爵 AJAZZ AK820 Pro 键盘（Jackrabbit QMK 固件）",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-pro-qmk",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FDFD",
        "wired_pid": ""
      }
    ],
    "products": [
      "ak820 pro",
      "ak820pro"
    ],
    "keywords": "AJAZZ 黑爵 AK820 Pro Jackrabbit QMK FDFD 键盘",
    "id": "ajazz-ak820-pro-qmk"
  },
  "p12-3554-f512": {
    "label": "Chimera V2 无线鼠标",
    "vendor": "CompX 公版",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F512",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Chimera V2 无线鼠标 CompX 公版 Chimera V2 3554 F512",
    "id": "p12-3554-f512"
  },
  "p12-36a7-a868": {
    "label": "万灵竞记 WLmouse Beast X Mini Pro 鼠标（36A7:A869）",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A869",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X Mini Pro 鼠标（36A7:A869） Beast X Mini Pro 8K receiver 36A7 A869",
    "id": "p12-36a7-a868"
  },
  "p12-36a7-a856": {
    "label": "万灵竞记 WLmouse Beast X V2 鼠标（无线）",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A856",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X V2 鼠标（无线） Beast X V2 36A7 A856",
    "id": "p12-36a7-a856"
  },
  "p12-36a7-a860": {
    "label": "万灵竞记 WLmouse Beast G 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A860",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A861",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast G 鼠标 Beast G 36A7 A860 A861",
    "id": "p12-36a7-a860"
  },
  "p12-260d-1074": {
    "label": "达尔优 DAREU EM901X 鼠标（1074 / 1090 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0022",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU EM901X 鼠标（1074 / 1090 接收器） EM901X 1074 1090 260D 0022",
    "id": "p12-260d-1074"
  },
  "p12-047d-80d6": {
    "label": "Kensington SlimBlade Pro 鼠标（未实机验证）",
    "vendor": "Kensington",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "047D",
        "pid": "80D6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Kensington SlimBlade Pro 鼠标（未实机验证） untested SlimBlade Pro 047D 80D6",
    "id": "p12-047d-80d6"
  },
  "p12-3299-006a": {
    "label": "ENDORFY LIX Plus Wireless 鼠标",
    "vendor": "ENDORFY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3299",
        "pid": "006A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY LIX Plus Wireless 鼠标 Endorfy Lix Plus 3299 006A",
    "id": "p12-3299-006a"
  },
  "p12-260d-1062": {
    "label": "达尔优 DAREU 无线鼠标（1062 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1062",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标（1062 接收器） 260D 1062",
    "id": "p12-260d-1062"
  },
  "p12-342d-e479": {
    "label": "EPOMAKER P75 键盘",
    "vendor": "EPOMAKER",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E479",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EPOMAKER P75 键盘 342D E479",
    "id": "p12-342d-e479"
  },
  "p12-342d-e489": {
    "label": "EPOMAKER Galaxy100 键盘",
    "vendor": "EPOMAKER",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E489",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EPOMAKER Galaxy100 键盘 342D E489",
    "id": "p12-342d-e489"
  },
  "p12-342d-e411": {
    "label": "RSQ 20055 2.4G 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E411",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "RSQ 20055 2.4G 键盘 SONiX 方案 342D E411",
    "id": "p12-342d-e411"
  },
  "p12-342d-e485": {
    "label": "Royal Kludge RK R75 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E485",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R75 键盘 342D E485",
    "id": "p12-342d-e485"
  },
  "p12-342d-e4bc": {
    "label": "红龙 Redragon Arlokks K742B 键盘",
    "vendor": "红龙 Redragon",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4BC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon Arlokks K742B 键盘 342D E4BC",
    "id": "p12-342d-e4bc"
  },
  "p12-342d-e4c2": {
    "label": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C2）",
    "vendor": "魔极客 MonsGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4C2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C2） 342D E4C2",
    "id": "p12-342d-e4c2"
  },
  "p12-342d-e407": {
    "label": "Lucky65 V2 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E407",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lucky65 V2 键盘 SONiX 方案 342D E407",
    "id": "p12-342d-e407"
  },
  "p12-388d-0003": {
    "label": "洛斐 Lofree Flow2 键盘",
    "vendor": "洛斐 Lofree",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "388D",
        "pid": "0003",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "洛斐 Lofree Flow2 键盘 388D 0003",
    "id": "p12-388d-0003"
  },
  "p12-36b0-30bd": {
    "label": "Essential75 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "30BD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Essential75 键盘 SONiX 方案 36B0 30BD",
    "id": "p12-36b0-30bd"
  },
  "p12-342d-e51a": {
    "label": "WEIKAV NUT65 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E51A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WEIKAV NUT65 键盘 342D E51A",
    "id": "p12-342d-e51a"
  },
  "p12-342d-e487": {
    "label": "Royal Kludge 2.4G 键盘接收器（E487）",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E487",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge 2.4G 键盘接收器（E487） 342D E487",
    "id": "p12-342d-e487"
  },
  "p12-342d-e537": {
    "label": "WEIKAV MAX102 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E537",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WEIKAV MAX102 键盘 342D E537",
    "id": "p12-342d-e537"
  },
  "p12-19f5-3245": {
    "label": "NuPhy Air75 V2 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "3245",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "NuPhy Air75 V2 键盘 19F5 3245",
    "id": "p12-19f5-3245"
  },
  "p12-342d-e49f": {
    "label": "Spade65 QMK 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E49F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Spade65 QMK 键盘 SONiX 方案 342D E49F",
    "id": "p12-342d-e49f"
  },
  "p12-0db0-8a8f": {
    "label": "微星 MSI FORGE GK600 TKL Wireless 键盘",
    "vendor": "微星 MSI",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "8A8F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "微星 MSI FORGE GK600 TKL Wireless 键盘 0DB0 8A8F",
    "id": "p12-0db0-8a8f"
  },
  "p12-55d4-0664": {
    "label": "W-SOFLE 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "55D4",
        "pid": "0664",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "W-SOFLE 键盘 SONiX 方案 55D4 0664",
    "id": "p12-55d4-0664"
  },
  "p12-fffe-003d": {
    "label": "CM81 Zeno 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "FFFE",
        "pid": "003D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CM81 Zeno 键盘 SONiX 方案 FFFE 003D",
    "id": "p12-fffe-003d"
  },
  "p12-fffe-0047": {
    "label": "Vortex NS75 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "FFFE",
        "pid": "0047",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Vortex NS75 键盘 SONiX 方案 FFFE 0047",
    "id": "p12-fffe-0047"
  },
  "p12-373b-1053": {
    "label": "MADLIONS MAD60 键盘",
    "vendor": "MADLIONS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1053",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MADLIONS MAD60 键盘 373B 1053",
    "id": "p12-373b-1053"
  },
  "p12-6d66-8888": {
    "label": "Meletrix Zoom75 键盘（6D66:8888）",
    "vendor": "Meletrix",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "6D66",
        "pid": "8888",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Meletrix Zoom75 键盘（6D66:8888） 6D66 8888",
    "id": "p12-6d66-8888"
  },
  "p12-373b-1151": {
    "label": "艾泰克 ATK A98 Pro 键盘",
    "vendor": "艾泰克 ATK",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1151",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A98 Pro 键盘 373B 1151",
    "id": "p12-373b-1151"
  },
  "p12-373b-1193": {
    "label": "REKT Hiro 60 键盘",
    "vendor": "REKT",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1193",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "REKT Hiro 60 键盘 373B 1193",
    "id": "p12-373b-1193"
  },
  "p12-373b-11ff": {
    "label": "艾泰克 ATK YOGO 75 PRO 键盘",
    "vendor": "艾泰克 ATK",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11FF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK YOGO 75 PRO 键盘 373B 11FF",
    "id": "p12-373b-11ff"
  },
  "p12-6d66-8572": {
    "label": "Meletrix Zoom64 键盘",
    "vendor": "Meletrix",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "6D66",
        "pid": "8572",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Meletrix Zoom64 键盘 6D66 8572",
    "id": "p12-6d66-8572"
  },
  "p12-36b0-3122": {
    "label": "CIDOO QK104 Pro 键盘",
    "vendor": "CIDOO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3122",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CIDOO QK104 Pro 键盘 36B0 3122",
    "id": "p12-36b0-3122"
  },
  "p12-342d-e4c5": {
    "label": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C5）",
    "vendor": "魔极客 MonsGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4C5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4C5） 342D E4C5",
    "id": "p12-342d-e4c5"
  },
  "p12-342d-e471": {
    "label": "EPOMAKER TIDE 75 键盘",
    "vendor": "EPOMAKER",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E471",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EPOMAKER TIDE 75 键盘 342D E471",
    "id": "p12-342d-e471"
  },
  "p12-19f5-32f5": {
    "label": "NuPhy Halo75 V2 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "32F5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "NuPhy Halo75 V2 键盘 19F5 32F5",
    "id": "p12-19f5-32f5"
  },
  "p12-36b0-3035": {
    "label": "CIDOO QK61 键盘",
    "vendor": "CIDOO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3035",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CIDOO QK61 键盘 36B0 3035",
    "id": "p12-36b0-3035"
  },
  "p12-36b0-3005": {
    "label": "Linky87 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "3005",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Linky87 键盘 SONiX 方案 36B0 3005",
    "id": "p12-36b0-3005"
  },
  "p12-342d-ea80": {
    "label": "IO by Red Square Custom 68 键盘",
    "vendor": "IO by Red Square",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "EA80",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IO by Red Square Custom 68 键盘 342D EA80",
    "id": "p12-342d-ea80"
  },
  "aula-sc580": {
    "id": "aula-sc580",
    "label": "狼蛛 AULA SC580 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-sc580se",
    "known_ids": [
      {
        "vid": "088D",
        "pid": "062E",
        "wired_pid": ""
      }
    ],
    "products": [
      "sc580"
    ],
    "keywords": "狼蛛 AULA SC580 鼠标 狼蛛 AULA"
  },
  "aula-sc580x": {
    "id": "aula-sc580x",
    "label": "狼蛛 AULA SC580X 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-sc580se",
    "known_ids": [
      {
        "vid": "088D",
        "pid": "062E",
        "wired_pid": ""
      }
    ],
    "products": [
      "sc580x"
    ],
    "keywords": "狼蛛 AULA SC580X 鼠标 狼蛛 AULA"
  },
  "p12-38a6-0001": {
    "label": "狼蛛 AULA A7 Pro 耳机（2.4G 接收器）",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "0001",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA A7 Pro 耳机（2.4G 接收器） A7Pro headset A7Pro headset 38A6 0001",
    "id": "p12-38a6-0001"
  },
  "p12-38b1-3411": {
    "label": "iKF V11 Pro 耳机",
    "vendor": "iKF",
    "icon": "headset",
    "link": "2.4G",
    "profile": "ikf-linkcodec",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "3411",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iKF V11 Pro 耳机 38B1 3411",
    "id": "p12-38b1-3411"
  },
  "p12-38b1-3412": {
    "label": "iKF King G 耳机",
    "vendor": "iKF",
    "icon": "headset",
    "link": "2.4G",
    "profile": "ikf-linkcodec",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "3412",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iKF King G 耳机 38B1 3412",
    "id": "p12-38b1-3412"
  },
  "p12-38b1-3418": {
    "label": "iKF 影刺 Pro 耳机",
    "vendor": "iKF",
    "icon": "headset",
    "link": "2.4G",
    "profile": "ikf-linkcodec",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "3418",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iKF 影刺 Pro 耳机 38B1 3418",
    "id": "p12-38b1-3418"
  },
  "p12-38b1-3419": {
    "label": "iKF V11 Pro 2.0 耳机",
    "vendor": "iKF",
    "icon": "headset",
    "link": "2.4G",
    "profile": "ikf-linkcodec",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "3419",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iKF V11 Pro 2.0 耳机 38B1 3419",
    "id": "p12-38b1-3419"
  },
  "p12-38b1-341a": {
    "label": "iKF V11 Turbo 耳机",
    "vendor": "iKF",
    "icon": "headset",
    "link": "2.4G",
    "profile": "ikf-linkcodec",
    "known_ids": [
      {
        "vid": "38B1",
        "pid": "341A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iKF V11 Turbo 耳机 38B1 341A",
    "id": "p12-38b1-341a"
  },
  "p12-248d-5b5f": {
    "label": "狼蛛 AULA SC580 SE 鼠标（5B5F 接收器 / 5B5E 有线）",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-sc580se",
    "known_ids": [
      {
        "vid": "248D",
        "pid": "5B5F",
        "wired_pid": ""
      },
      {
        "vid": "248D",
        "pid": "5B5E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC580 SE 鼠标（5B5F 接收器 / 5B5E 有线） SC580 SE receiver cable 248D 5B5F 5B5E",
    "id": "p12-248d-5b5f"
  },
  "p12-046a-01f9": {
    "label": "樱桃 CHERRY PIXIU 75 Pokemon 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY PIXIU 75 Pokemon 键盘 Pokemon 宝可梦 联名 046A 01F9",
    "id": "p12-046a-01f9"
  },
  "p12-046a-01e8": {
    "label": "樱桃 CHERRY PIXIU 98 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01E8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY PIXIU 98 键盘 PIXIU 98 046A 01E8",
    "id": "p12-046a-01e8"
  },
  "p12-046a-01db": {
    "label": "樱桃 CHERRY MX 8.3 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01DB",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01DA",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 8.3 键盘 MX 8.3 046A 01DB 01DA",
    "id": "p12-046a-01db"
  },
  "p12-046a-00ec": {
    "label": "樱桃 CHERRY MX 8.2 TKL 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "00EC",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "00E5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 8.2 TKL 键盘 MX 8.2 TKL 046A 00EC 00E5",
    "id": "p12-046a-00ec"
  },
  "p12-046a-01c3": {
    "label": "樱桃 CHERRY MX 8.2 Xaga 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01C3",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01C2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 8.2 Xaga 键盘 MX 8.2 Xaga 046A 01C3 01C2",
    "id": "p12-046a-01c3"
  },
  "p12-046a-01ac": {
    "label": "樱桃 CHERRY MX 2.0S 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01AC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 2.0S 键盘 MX 2.0S 046A 01AC",
    "id": "p12-046a-01ac"
  },
  "p12-046a-01cf": {
    "label": "樱桃 CHERRY MX 3.0S Pokemon 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01CF",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01CE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 3.0S Pokemon 键盘 Pokemon 宝可梦 联名 046A 01CF 01CE",
    "id": "p12-046a-01cf"
  },
  "p12-046a-0305": {
    "label": "樱桃 CHERRY MX 3.0S Pro RGB 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "0305",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 3.0S Pro RGB 键盘 MX 3.0S Pro RGB 046A 0305",
    "id": "p12-046a-0305"
  },
  "p12-046a-01f1": {
    "label": "樱桃 CHERRY MX 10.1 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01F1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MX 10.1 键盘 MX 10.1 046A 01F1",
    "id": "p12-046a-01f1"
  },
  "p12-1b1c-2b28": {
    "label": "海盗船 Corsair Sabre V2 Pro Ultralight 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B28",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "海盗船 Corsair Sabre V2 Pro Ultralight 鼠标 1B1C 2B28",
    "id": "p12-1b1c-2b28"
  },
  "p12-1b1c-2b35": {
    "label": "海盗船 Corsair Sabre V2 Pro Wireless CF 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B35",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "海盗船 Corsair Sabre V2 Pro Wireless CF 鼠标 Sabre v2 PRO WIRELESS CF 1B1C 2B35",
    "id": "p12-1b1c-2b35"
  },
  "p12-260d-1257": {
    "label": "达尔优 DAREU AE7 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1257",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU AE7 鼠标 260D 1257",
    "id": "p12-260d-1257"
  },
  "p12-260d-1118": {
    "label": "达尔优 DAREU A950G 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1118",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950G 鼠标 260D 1118",
    "id": "p12-260d-1118"
  },
  "p12-260d-1112": {
    "label": "达尔优 DAREU A950 Pro 鼠标（260D:1112）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1112",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950 Pro 鼠标（260D:1112） A950 Pro 无线鼠标 260D 1112",
    "id": "p12-260d-1112"
  },
  "p12-260d-1334": {
    "label": "达尔优 DAREU A950 Wing 鼠标（260D:1334）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1334",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950 Wing 鼠标（260D:1334） 260D 1334",
    "id": "p12-260d-1334"
  },
  "p12-260d-1108": {
    "label": "达尔优 DAREU 无线鼠标（1108 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1108",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标（1108 接收器） 260D 1108",
    "id": "p12-260d-1108"
  },
  "p12-260d-1219": {
    "label": "达尔优 DAREU 无线鼠标（1219 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1219",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标（1219 接收器） 260D 1219",
    "id": "p12-260d-1219"
  },
  "p12-260d-1227": {
    "label": "达尔优 DAREU 无线鼠标（1227 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1227",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标（1227 接收器） 260D 1227",
    "id": "p12-260d-1227"
  },
  "p12-260d-1288": {
    "label": "达尔优 DAREU 无线鼠标（1288 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1288",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标（1288 接收器） 260D 1288",
    "id": "p12-260d-1288"
  },
  "p12-3233-0018": {
    "label": "Ducky One X 键盘",
    "vendor": "Ducky / Varmilo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3233",
        "pid": "0018",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Ducky One X 键盘 Ducky / Varmilo One X 3233 0018",
    "id": "p12-3233-0018"
  },
  "p12-3233-001a": {
    "label": "Ducky 无线键盘（3233:001A）",
    "vendor": "Ducky / Varmilo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3233",
        "pid": "001A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Ducky 无线键盘（3233:001A） Ducky / Varmilo 3233 001A",
    "id": "p12-3233-001a"
  },
  "p12-3233-001c": {
    "label": "Ducky One X Mini 键盘",
    "vendor": "Ducky / Varmilo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3233",
        "pid": "001C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Ducky One X Mini 键盘 Ducky / Varmilo One X Mini 3233 001C",
    "id": "p12-3233-001c"
  },
  "p12-3783-9001": {
    "label": "Varmilo 无线键盘接收器（3783:9001）",
    "vendor": "Ducky / Varmilo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3783",
        "pid": "9001",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Varmilo 无线键盘接收器（3783:9001） Ducky / Varmilo 3783 9001",
    "id": "p12-3783-9001"
  },
  "p12-320f-5048": {
    "label": "IQUNIX 无线键盘接收器（320F:5048）",
    "vendor": "IQUNIX",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5048",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IQUNIX 无线键盘接收器（320F:5048） 320F 5048",
    "id": "p12-320f-5048"
  },
  "p12-320f-511c": {
    "label": "红龙 Redragon K719 PRO 键盘",
    "vendor": "红龙 Redragon",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "511C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon K719 PRO 键盘 320F 511C",
    "id": "p12-320f-511c"
  },
  "p12-320f-22aa": {
    "label": "红龙 Redragon K552 无线键盘",
    "vendor": "红龙 Redragon",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22AA",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon K552 无线键盘 320F 22AA",
    "id": "p12-320f-22aa"
  },
  "p12-320f-5152": {
    "label": "艾酷 Akko 无线键盘（320F:5152）",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5152",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾酷 Akko 无线键盘（320F:5152） Akko 320F 5152",
    "id": "p12-320f-5152"
  },
  "p12-320f-50bd": {
    "label": "CMK NX108 键盘",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "50BD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CMK NX108 键盘 Evision 方案 320F 50BD",
    "id": "p12-320f-50bd"
  },
  "p12-320f-50a0": {
    "label": "Evision 方案 无线键盘（50A0 接收器）",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "50A0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线键盘（50A0 接收器） 320F 50A0",
    "id": "p12-320f-50a0"
  },
  "p12-320f-50c1": {
    "label": "Evision 方案 无线键盘（50C1 接收器）",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "50C1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线键盘（50C1 接收器） 320F 50C1",
    "id": "p12-320f-50c1"
  },
  "p12-320f-50e5": {
    "label": "Evision 方案 无线键盘（50E5 接收器）",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "50E5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线键盘（50E5 接收器） 320F 50E5",
    "id": "p12-320f-50e5"
  },
  "p12-320f-5125": {
    "label": "Evision 方案 无线键盘（5125 接收器）",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5125",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线键盘（5125 接收器） 320F 5125",
    "id": "p12-320f-5125"
  },
  "p12-17ef-614b": {
    "label": "联想拯救者 Legion K7 键盘",
    "vendor": "联想 拯救者",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "614B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion K7 键盘 联想 拯救者 17EF 614B",
    "id": "p12-17ef-614b"
  },
  "p12-17ef-61a2": {
    "label": "联想 Lenovo 小新 K5 Pro 键盘",
    "vendor": "联想 Lenovo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61A2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想 Lenovo 小新 K5 Pro 键盘 XiaoXin K5 Pro 17EF 61A2",
    "id": "p12-17ef-61a2"
  },
  "p12-2717-50a9": {
    "label": "小米 Xiaomi MK71 Pro 键盘",
    "vendor": "小米 Xiaomi",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "2717",
        "pid": "50A9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "小米 Xiaomi MK71 Pro 键盘 2717 50A9",
    "id": "p12-2717-50a9"
  },
  "p12-24ae-407b": {
    "label": "雷柏 Rapoo V500PRO 键盘",
    "vendor": "雷柏 Rapoo",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "407B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo V500PRO 键盘 24AE 407B",
    "id": "p12-24ae-407b"
  },
  "p12-35bb-d011": {
    "label": "漫步者 HECATE G2M PRO 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D011",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G2M PRO 鼠标 35BB D011",
    "id": "p12-35bb-d011"
  },
  "p12-35bb-d013": {
    "label": "漫步者 HECATE G5M Pro 鼠标（35BB:D013）",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D013",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G5M Pro 鼠标（35BB:D013） 35BB D013",
    "id": "p12-35bb-d013"
  },
  "p12-35bb-d017": {
    "label": "漫步者 HECATE G5M Ultra 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D017",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G5M Ultra 鼠标 35BB D017",
    "id": "p12-35bb-d017"
  },
  "p12-17ef-61af": {
    "label": "联想拯救者 Legion M6X 鼠标（17EF:61AF）",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-sc580se",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61AF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion M6X 鼠标（17EF:61AF） 联想 拯救者 17EF 61AF",
    "id": "p12-17ef-61af"
  },
  "p12-24ae-1205": {
    "label": "雷柏 Rapoo VT9 PRO 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1205",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo VT9 PRO 鼠标 VT9 PRO 24AE 1205",
    "id": "p12-24ae-1205"
  },
  "p12-24ae-1211": {
    "label": "雷柏 Rapoo 无线鼠标（1211 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1211",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1211 接收器） 24AE 1211",
    "id": "p12-24ae-1211"
  },
  "p12-24ae-1227": {
    "label": "雷柏 Rapoo 无线鼠标（1227 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1227",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1227 接收器） 24AE 1227",
    "id": "p12-24ae-1227"
  },
  "p12-24ae-1230": {
    "label": "雷柏 Rapoo 无线鼠标（1230 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1230",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1230 接收器） 24AE 1230",
    "id": "p12-24ae-1230"
  },
  "p12-24ae-1231": {
    "label": "雷柏 Rapoo 无线鼠标（1231 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1231",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1231 接收器） 24AE 1231",
    "id": "p12-24ae-1231"
  },
  "p12-24ae-1235": {
    "label": "雷柏 Rapoo 无线鼠标（1235 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1235",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1235 接收器） 24AE 1235",
    "id": "p12-24ae-1235"
  },
  "p12-342d-e554": {
    "label": "WEIKAV NUT108 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E554",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WEIKAV NUT108 键盘 342D E554",
    "id": "p12-342d-e554"
  },
  "p12-342d-e4d2": {
    "label": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4D2）",
    "vendor": "魔极客 MonsGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4D2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "魔极客 MonsGeek M1 V5 VIA 键盘（342D:E4D2） 342D E4D2",
    "id": "p12-342d-e4d2"
  },
  "p12-342d-e4d3": {
    "label": "魔极客 MonsGeek M2 V5 VIA 键盘",
    "vendor": "魔极客 MonsGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4D3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "魔极客 MonsGeek M2 V5 VIA 键盘 342D E4D3",
    "id": "p12-342d-e4d3"
  },
  "p12-342d-e4e3": {
    "label": "艾酷 Akko Gem 01 键盘",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E4E3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾酷 Akko Gem 01 键盘 342D E4E3",
    "id": "p12-342d-e4e3"
  },
  "p12-342d-e494": {
    "label": "iLovbee B98 键盘",
    "vendor": "iLovbee",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E494",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iLovbee B98 键盘 342D E494",
    "id": "p12-342d-e494"
  },
  "p12-342d-e538": {
    "label": "Lucky65 V3 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E538",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lucky65 V3 键盘 SONiX 方案 342D E538",
    "id": "p12-342d-e538"
  },
  "p12-342d-e453": {
    "label": "Royal Kludge 2.4G 键盘接收器（E453）",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E453",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge 2.4G 键盘接收器（E453） 342D E453",
    "id": "p12-342d-e453"
  },
  "p12-342d-e406": {
    "label": "SONiX 方案 无线键盘（E406 接收器）",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E406",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SONiX 方案 无线键盘（E406 接收器） 342D E406",
    "id": "p12-342d-e406"
  },
  "p12-342d-e421": {
    "label": "SONiX 方案 无线键盘（E421 接收器）",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E421",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SONiX 方案 无线键盘（E421 接收器） 342D E421",
    "id": "p12-342d-e421"
  },
  "p12-342d-e50a": {
    "label": "SONiX 方案 无线键盘（E50A 接收器）",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E50A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SONiX 方案 无线键盘（E50A 接收器） 342D E50A",
    "id": "p12-342d-e50a"
  },
  "p12-342d-e543": {
    "label": "SONiX 方案 无线键盘（E543 接收器）",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E543",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SONiX 方案 无线键盘（E543 接收器） 342D E543",
    "id": "p12-342d-e543"
  },
  "p12-36a7-a859": {
    "label": "万灵竞记 WLmouse Huan M 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A859",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Huan M 鼠标 HUAN M HUAN M 36A7 A859",
    "id": "p12-36a7-a859"
  },
  "p12-36a7-a881": {
    "label": "万灵竞记 WLmouse Beast X Max 鼠标（有线）",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A881",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X Max 鼠标（有线） Beast MAX cable 36A7 A881",
    "id": "p12-36a7-a881"
  },
  "p12-320f-7065": {
    "label": "漫步者 HECATE G3M PRO 鼠标（7065）",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "7065",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G3M PRO 鼠标（7065） 320F 7065",
    "id": "p12-320f-7065"
  },
  "p12-320f-7063": {
    "label": "漫步者 HECATE G4M PRO 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "7063",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G4M PRO 鼠标 320F 7063",
    "id": "p12-320f-7063"
  },
  "p12-320f-7067": {
    "label": "漫步者 HECATE G4K 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "7067",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G4K 鼠标 320F 7067",
    "id": "p12-320f-7067"
  },
  "p12-35bb-d00f": {
    "label": "漫步者 HECATE RX01 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D00F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE RX01 鼠标 35BB D00F",
    "id": "p12-35bb-d00f"
  },
  "p12-320f-225b": {
    "label": "多彩 DELUX 无线鼠标（225B 接收器）",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "225B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "多彩 DELUX 无线鼠标（225B 接收器） 320F 225B",
    "id": "p12-320f-225b"
  },
  "p12-320f-228a": {
    "label": "多彩 DELUX M700 PRO+ 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "228A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "多彩 DELUX M700 PRO+ 鼠标 320F 228A",
    "id": "p12-320f-228a"
  },
  "p12-320f-2260": {
    "label": "多彩 DELUX 无线鼠标（2260 接收器）",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "2260",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "多彩 DELUX 无线鼠标（2260 接收器） 320F 2260",
    "id": "p12-320f-2260"
  },
  "p12-320f-2284": {
    "label": "机械师 MACHENIKE L8 Max 鼠标（2284 接收器）",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "2284",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE L8 Max 鼠标（2284 接收器） 320F 2284",
    "id": "p12-320f-2284"
  },
  "p12-320f-225f": {
    "label": "机械师 MACHENIKE L8 Max 鼠标（225F 接收器）",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "225F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE L8 Max 鼠标（225F 接收器） 320F 225F",
    "id": "p12-320f-225f"
  },
  "p12-320f-2261": {
    "label": "Evision 方案 无线鼠标（2261 接收器）",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "2261",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线鼠标（2261 接收器） 320F 2261",
    "id": "p12-320f-2261"
  },
  "p12-320f-227c": {
    "label": "Evision 方案 无线鼠标（227C 接收器）",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "227C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线鼠标（227C 接收器） 320F 227C",
    "id": "p12-320f-227c"
  },
  "p12-320f-222f": {
    "label": "Evision 方案 无线鼠标（222F 接收器）",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "222F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Evision 方案 无线鼠标（222F 接收器） 320F 222F",
    "id": "p12-320f-222f"
  },
  "p12-320f-2298": {
    "label": "Kondor SG7 鼠标",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "2298",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Kondor SG7 鼠标 Evision 方案 320F 2298",
    "id": "p12-320f-2298"
  },
  "p12-320f-22b5": {
    "label": "CB Umbra 鼠标",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22B5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CB Umbra 鼠标 Evision 方案 320F 22B5",
    "id": "p12-320f-22b5"
  },
  "p12-320f-22af": {
    "label": "F18 无线鼠标",
    "vendor": "Evision 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22AF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "F18 无线鼠标 Evision 方案 320F 22AF",
    "id": "p12-320f-22af"
  },
  "p12-320f-2275": {
    "label": "黑爵 AJAZZ AJ199 PRO 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "2275",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ199 PRO 鼠标 320F 2275",
    "id": "p12-320f-2275"
  },
  "p12-17ef-6197": {
    "label": "联想拯救者 Legion M410 鼠标（6197）",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "6197",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion M410 鼠标（6197） 联想 拯救者 17EF 6197",
    "id": "p12-17ef-6197"
  },
  "p12-17ef-6198": {
    "label": "联想拯救者 Legion M410 鼠标（6198）",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "6198",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion M410 鼠标（6198） 联想 拯救者 17EF 6198",
    "id": "p12-17ef-6198"
  },
  "p12-17ef-627f": {
    "label": "联想拯救者 Legion M220 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "627F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion M220 鼠标 联想 拯救者 17EF 627F",
    "id": "p12-17ef-627f"
  },
  "p12-3879-1110": {
    "label": "WALLHACK M-001 鼠标",
    "vendor": "WALLHACK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3879",
        "pid": "1110",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WALLHACK M-001 鼠标 3879 1110",
    "id": "p12-3879-1110"
  },
  "p12-362d-1310": {
    "label": "SKN 青鸟 75 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "1310",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青鸟 75 键盘 362D 1310",
    "id": "p12-362d-1310"
  },
  "p12-362d-1313": {
    "label": "SKN 青龙 4.0 键盘（362D:1313）",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "1313",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青龙 4.0 键盘（362D:1313） 362D 1313",
    "id": "p12-362d-1313"
  },
  "p12-362d-1316": {
    "label": "SKN 青鸟 75 HE 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "1316",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青鸟 75 HE 键盘 362D 1316",
    "id": "p12-362d-1316"
  },
  "p12-362d-1329": {
    "label": "SKN 青龙 JT Ultra 8K 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "1329",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青龙 JT Ultra 8K 键盘 362D 1329",
    "id": "p12-362d-1329"
  },
  "p12-362d-132b": {
    "label": "SKN 青龙 4.0 Ultra 8K 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "132B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青龙 4.0 Ultra 8K 键盘 362D 132B",
    "id": "p12-362d-132b"
  },
  "p12-362d-150c": {
    "label": "贱驴 JamesDonkey A3 HE 键盘",
    "vendor": "贱驴 JamesDonkey",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qmk-via",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "150C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "贱驴 JamesDonkey A3 HE 键盘 362D 150C",
    "id": "p12-362d-150c"
  },
  "p12-36b0-300e": {
    "label": "EVO80 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "300E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EVO80 键盘 SONiX 方案 36B0 300E",
    "id": "p12-36b0-300e"
  },
  "p12-36b0-30a9": {
    "label": "EVO75 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "30A9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EVO75 键盘 SONiX 方案 36B0 30A9",
    "id": "p12-36b0-30a9"
  },
  "p12-36b0-30c3": {
    "label": "Essential75W 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "30C3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Essential75W 键盘 SONiX 方案 36B0 30C3",
    "id": "p12-36b0-30c3"
  },
  "p12-36b0-30cc": {
    "label": "CIDOO QK75 键盘",
    "vendor": "CIDOO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "30CC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CIDOO QK75 键盘 36B0 30CC",
    "id": "p12-36b0-30cc"
  },
  "p12-36b0-30db": {
    "label": "Impact 80 JIS 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "36B0",
        "pid": "30DB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Impact 80 JIS 键盘 SONiX 方案 36B0 30DB",
    "id": "p12-36b0-30db"
  },
  "p12-19f5-3265": {
    "label": "NuPhy Air96 V2 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "3265",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "NuPhy Air96 V2 键盘 19F5 3265",
    "id": "p12-19f5-3265"
  },
  "p12-342d-e40b": {
    "label": "Terra Nova 2.4G 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E40B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Terra Nova 2.4G 键盘 SONiX 方案 342D E40B",
    "id": "p12-342d-e40b"
  },
  "p12-1ea7-ced3": {
    "label": "Meletrix Zoom75 键盘（1EA7:CED3）",
    "vendor": "Meletrix",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "1EA7",
        "pid": "CED3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Meletrix Zoom75 键盘（1EA7:CED3） 1EA7 CED3",
    "id": "p12-1ea7-ced3"
  },
  "p12-222c-111c": {
    "label": "Jiffy 75 LP 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "222C",
        "pid": "111C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Jiffy 75 LP 键盘 SONiX 方案 222C 111C",
    "id": "p12-222c-111c"
  },
  "p12-28e9-3199": {
    "label": "MMD KM40 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "28E9",
        "pid": "3199",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MMD KM40 键盘 SONiX 方案 28E9 3199",
    "id": "p12-28e9-3199"
  },
  "p12-28e9-cb0c": {
    "label": "Bread65 V2 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "28E9",
        "pid": "CB0C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Bread65 V2 键盘 SONiX 方案 28E9 CB0C",
    "id": "p12-28e9-cb0c"
  },
  "p12-28e9-cb66": {
    "label": "HY64 V2 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "28E9",
        "pid": "CB66",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HY64 V2 键盘 SONiX 方案 28E9 CB66",
    "id": "p12-28e9-cb66"
  },
  "p12-3869-63e1": {
    "label": "IQUNIX EV63 键盘（3869:63E1）",
    "vendor": "IQUNIX",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "3869",
        "pid": "63E1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IQUNIX EV63 键盘（3869:63E1） 3869 63E1",
    "id": "p12-3869-63e1"
  },
  "p12-3869-7c18": {
    "label": "IQUNIX EV63 键盘（3869:7C18）",
    "vendor": "IQUNIX",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "3869",
        "pid": "7C18",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IQUNIX EV63 键盘（3869:7C18） 3869 7C18",
    "id": "p12-3869-7c18"
  },
  "p12-379a-0303": {
    "label": "Rockfall 3 Wireless 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0303",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Rockfall 3 Wireless 键盘 SONiX 方案 379A 0303",
    "id": "p12-379a-0303"
  },
  "p12-514b-4d02": {
    "label": "Qwertykeys QK80 MK2 键盘",
    "vendor": "Qwertykeys",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "514B",
        "pid": "4D02",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Qwertykeys QK80 MK2 键盘 514B 4D02",
    "id": "p12-514b-4d02"
  },
  "p12-a1c3-b0bb": {
    "label": "ONIONITE87 键盘",
    "vendor": "SONiX 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "A1C3",
        "pid": "B0BB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ONIONITE87 键盘 SONiX 方案 A1C3 B0BB",
    "id": "p12-a1c3-b0bb"
  },
  "p12-12d1-10dd": {
    "label": "华为 HUAWEI Mouse GT 鼠标",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10DD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI Mouse GT 鼠标 12D1 10DD",
    "id": "p12-12d1-10dd"
  },
  "p12-12d1-10db": {
    "label": "华为 HUAWEI Mouse CD28S 鼠标",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10DB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI Mouse CD28S 鼠标 12D1 10DB",
    "id": "p12-12d1-10db"
  },
  "p12-12d1-10e5": {
    "label": "华为 HUAWEI 无线鼠标（10E5）",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10E5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI 无线鼠标（10E5） 12D1 10E5",
    "id": "p12-12d1-10e5"
  },
  "p12-12d1-10e3": {
    "label": "华为 HUAWEI Mouse HH26K 鼠标",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10E3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI Mouse HH26K 鼠标 12D1 10E3",
    "id": "p12-12d1-10e3"
  },
  "p12-24ae-1213": {
    "label": "雷柏 Rapoo V30 PRO 4K 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1213",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo V30 PRO 4K 鼠标 V30 PRO 4K 24AE 1213",
    "id": "p12-24ae-1213"
  },
  "p12-24ae-1845": {
    "label": "雷柏 Rapoo VT960PRO 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1845",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo VT960PRO 鼠标 VT960PRO 24AE 1845",
    "id": "p12-24ae-1845"
  },
  "p12-24ae-184b": {
    "label": "雷柏 Rapoo 无线鼠标（184B 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "184B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（184B 接收器） 24AE 184B",
    "id": "p12-24ae-184b"
  },
  "p12-24ae-1861": {
    "label": "雷柏 Rapoo VT9PRO Mini 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1861",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo VT9PRO Mini 鼠标 VT9PRO Mini 24AE 1861",
    "id": "p12-24ae-1861"
  },
  "p12-0d8c-033b": {
    "label": "Lunacy Louder 耳机",
    "vendor": "Lunacy",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "033B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lunacy Louder 耳机 0D8C 033B",
    "id": "p12-0d8c-033b"
  },
  "p12-0d8c-0331": {
    "label": "西伯利亚 XIBERIA S21GS PRO 耳机",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "0331",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "西伯利亚 XIBERIA S21GS PRO 耳机 0D8C 0331",
    "id": "p12-0d8c-0331"
  },
  "p12-0d8c-0347": {
    "label": "西伯利亚 XIBERIA K03S 耳机（C-Media 通道）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "0347",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "西伯利亚 XIBERIA K03S 耳机（C-Media 通道） 0D8C 0347",
    "id": "p12-0d8c-0347"
  },
  "p12-0d8c-0379": {
    "label": "IO by Red Square Graphite 2 Pro 耳机（C-Media 通道）",
    "vendor": "IO by Red Square",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "0379",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IO by Red Square Graphite 2 Pro 耳机（C-Media 通道） 0D8C 0379",
    "id": "p12-0d8c-0379"
  },
  "p12-2b0d-0168": {
    "label": "Lomz Clear W 耳机",
    "vendor": "Lomz",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "2B0D",
        "pid": "0168",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lomz Clear W 耳机 2B0D 0168",
    "id": "p12-2b0d-0168"
  },
  "p12-3299-2725": {
    "label": "Crave Pro Wireless 耳机",
    "vendor": "C-Media 方案",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "3299",
        "pid": "2725",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Crave Pro Wireless 耳机 C-Media 方案 3299 2725",
    "id": "p12-3299-2725"
  },
  "p12-1b1c-2a13": {
    "label": "海盗船 Corsair HS35 v3 耳机",
    "vendor": "海盗船 Corsair",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2A13",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "海盗船 Corsair HS35 v3 耳机 1B1C 2A13",
    "id": "p12-1b1c-2a13"
  },
  "p12-10d6-0019": {
    "label": "威界 VXE V1 耳机（C-Media 通道）",
    "vendor": "威界 VXE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "10D6",
        "pid": "0019",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "威界 VXE V1 耳机（C-Media 通道） 10D6 0019",
    "id": "p12-10d6-0019"
  },
  "p12-38a6-0020": {
    "label": "狼蛛 AULA A8 耳机",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "0020",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA A8 耳机 AULA A8 38A6 0020",
    "id": "p12-38a6-0020"
  },
  "p12-38a6-0002": {
    "label": "狼蛛 AULA A7 耳机",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "0002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA A7 耳机 AULA A7 38A6 0002",
    "id": "p12-38a6-0002"
  },
  "p12-369b-0044": {
    "label": "机械师 MACHENIKE L8 Max 鼠标（369B:0044）",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0044",
        "wired_pid": "0043"
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE L8 Max 鼠标（369B:0044） L8 Max 369B 0044",
    "id": "p12-369b-0044"
  },
  "p12-369b-0144": {
    "label": "雷神 THUNDEROBOT 无线鼠标（369B:0144）",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0144",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT 无线鼠标（369B:0144） 369B 0144",
    "id": "p12-369b-0144"
  },
  "p12-369b-0014": {
    "label": "机械师 MACHENIKE L8 Max 8K 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0014",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE L8 Max 8K 鼠标 L8 Max 8K 369B 0014",
    "id": "p12-369b-0014"
  },
  "p12-369b-0023": {
    "label": "雷神 THUNDEROBOT ML903 鼠标（369B:0023）",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0023",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT ML903 鼠标（369B:0023） ML903 369B 0023",
    "id": "p12-369b-0023"
  },
  "p12-369b-00b3": {
    "label": "玄熊猫 MpandaMouse P1 鼠标（369B:00B3）",
    "vendor": "玄熊猫 MpandaMouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "00B3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "玄熊猫 MpandaMouse P1 鼠标（369B:00B3） 369B 00B3",
    "id": "p12-369b-00b3"
  },
  "p12-369b-0184": {
    "label": "IQUNIX Q101 MS 鼠标",
    "vendor": "IQUNIX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0184",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IQUNIX Q101 MS 鼠标 369B 0184",
    "id": "p12-369b-0184"
  },
  "p12-369b-0304": {
    "label": "雷神 THUNDEROBOT BlackShark 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "369B",
        "pid": "0304",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT BlackShark 鼠标 BlackShark 369B 0304",
    "id": "p12-369b-0304"
  },
  "p12-363c-ff99": {
    "label": "雷神 THUNDEROBOT G03 Pro 8K 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "FF99",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT G03 Pro 8K 鼠标 363C FF99",
    "id": "p12-363c-ff99"
  },
  "p12-363c-ff9f": {
    "label": "雷神 THUNDEROBOT G03 Ultra 8K 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "FF9F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT G03 Ultra 8K 鼠标 363C FF9F",
    "id": "p12-363c-ff9f"
  },
  "p12-363c-ff93": {
    "label": "雷神 THUNDEROBOT G04 Air 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "FF93",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT G04 Air 鼠标 363C FF93",
    "id": "p12-363c-ff93"
  },
  "p12-363c-ff9b": {
    "label": "雷神 THUNDEROBOT G04 Pro 8K 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "FF9B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT G04 Pro 8K 鼠标 363C FF9B",
    "id": "p12-363c-ff9b"
  },
  "p12-363c-ff9d": {
    "label": "雷神 THUNDEROBOT G04 Ultra 8K 鼠标",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "FF9D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT G04 Ultra 8K 鼠标 363C FF9D",
    "id": "p12-363c-ff9d"
  },
  "p12-a8a9-2222": {
    "label": "YJX / 黑爵 AJAZZ 无线鼠标（A8A9）",
    "vendor": "YJX / 黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "yjx-mouse-f0",
    "known_ids": [
      {
        "vid": "A8A9",
        "pid": "2213",
        "wired_pid": ""
      },
      {
        "vid": "A8A9",
        "pid": "2214",
        "wired_pid": ""
      },
      {
        "vid": "A8A9",
        "pid": "2218",
        "wired_pid": ""
      },
      {
        "vid": "A8A9",
        "pid": "2222",
        "wired_pid": ""
      },
      {
        "vid": "A8A9",
        "pid": "2224",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "无线鼠标（A8A9:2222） 其他 A8A9 2222 2213 2214 2218 2222 2224",
    "id": "p12-a8a9-2222"
  },
  "p12-24ae-186a": {
    "label": "雷柏 Rapoo 无线鼠标（24AE:186A）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "186A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（24AE:186A） 24AE 186A",
    "id": "p12-24ae-186a"
  },
  "p12-12d1-10d8": {
    "label": "华为 HUAWEI CD26-R 鼠标",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10D8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI CD26-R 鼠标 12D1 10D8",
    "id": "p12-12d1-10d8"
  },
  "p12-3973-0213": {
    "label": "X7s Pro Max 鼠标",
    "vendor": "其他",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "3973",
        "pid": "0213",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "X7s Pro Max 鼠标 其他 3973 0213",
    "id": "p12-3973-0213"
  },
  "p12-046a-01d3": {
    "label": "樱桃 CHERRY M50 鼠标",
    "vendor": "樱桃 CHERRY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01D3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY M50 鼠标 046A 01D3",
    "id": "p12-046a-01d3"
  },
  "p12-24ae-1844": {
    "label": "雷柏 Rapoo 无线鼠标（1844 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1844",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1844 接收器） 24AE 1844",
    "id": "p12-24ae-1844"
  },
  "p12-24ae-1846": {
    "label": "雷柏 Rapoo 无线鼠标（1846 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1846",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1846 接收器） 24AE 1846",
    "id": "p12-24ae-1846"
  },
  "p12-24ae-1847": {
    "label": "雷柏 Rapoo 无线鼠标（1847 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1847",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1847 接收器） 24AE 1847",
    "id": "p12-24ae-1847"
  },
  "p12-24ae-1849": {
    "label": "雷柏 Rapoo 无线鼠标（1849 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1849",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1849 接收器） 24AE 1849",
    "id": "p12-24ae-1849"
  },
  "p12-24ae-1851": {
    "label": "雷柏 Rapoo 无线鼠标（1851 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1851",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1851 接收器） 24AE 1851",
    "id": "p12-24ae-1851"
  },
  "p12-24ae-1871": {
    "label": "雷柏 Rapoo 无线鼠标（1871 接收器）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raptoo-vt-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1871",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷柏 Rapoo 无线鼠标（1871 接收器） 24AE 1871",
    "id": "p12-24ae-1871"
  },
  "p12-7768-6426": {
    "label": "黑爵 AJAZZ AJ159 NearLink 接收器（7768:6426）",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6426",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ159 NearLink 接收器（7768:6426） NearLink receivers AJ159 7768 6426",
    "id": "p12-7768-6426"
  },
  "p12-7768-6d26": {
    "label": "黑爵 AJAZZ AJ159 NL 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6D26",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ159 NL 鼠标 7768 6D26",
    "id": "p12-7768-6d26"
  },
  "p12-7768-6d25": {
    "label": "黑爵 AJAZZ AJ159 NL P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6D25",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ159 NL P 鼠标 7768 6D25",
    "id": "p12-7768-6d25"
  },
  "p12-7768-642d": {
    "label": "黑爵 AJAZZ AJ179 NL 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "642D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ179 NL 鼠标 7768 642D",
    "id": "p12-7768-642d"
  },
  "p12-7768-642e": {
    "label": "黑爵 AJAZZ AJ179 NL P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "642E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ179 NL P 鼠标 7768 642E",
    "id": "p12-7768-642e"
  },
  "p12-7768-6438": {
    "label": "NearLink 无线鼠标（7768:6438）",
    "vendor": "其他",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6438",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "NearLink 无线鼠标（7768:6438） 其他 SLE 7768 6438",
    "id": "p12-7768-6438"
  },
  "p12-7768-642c": {
    "label": "英菲克 Inphic IN9 SLE 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "thunderobot-ml903",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "642C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "英菲克 Inphic IN9 SLE 鼠标 7768 642C",
    "id": "p12-7768-642c"
  },
  "p12-0c45-fefd": {
    "label": "黑爵 AJAZZ AK820 Max 键盘接收器（0C45:FEFD）",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AK820 Max 键盘接收器（0C45:FEFD） AK820 MAX dongle 0C45 FEFD",
    "id": "p12-0c45-fefd"
  },
  "cherry-mx30s": {
    "id": "cherry-mx30s",
    "label": "樱桃 CHERRY MX 3.0S Wireless 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "00EA",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "00E3",
        "wired_pid": ""
      }
    ],
    "products": [
      "mx 3.0s"
    ],
    "keywords": "樱桃 CHERRY MX 3.0S Wireless 键盘 樱桃 CHERRY"
  },
  "cherry-mx-lp-21": {
    "id": "cherry-mx-lp-21",
    "label": "樱桃 CHERRY MX-LP 2.1 Compact Wireless 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx30s",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01B7",
        "wired_pid": ""
      },
      {
        "vid": "046A",
        "pid": "01B2",
        "wired_pid": ""
      }
    ],
    "products": [
      "mx-lp 2.1"
    ],
    "keywords": "樱桃 CHERRY MX-LP 2.1 Compact Wireless 键盘 樱桃 CHERRY"
  },
  "semico-a047": {
    "label": "Semico 方案 USB Gaming Keyboard 键盘（1A2C:A047）",
    "vendor": "Semico 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "semico-keyboard",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "A047",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Semico 方案 USB Gaming Keyboard 键盘（1A2C:A047） USB Gaming Keyboard 1A2C A047",
    "id": "semico-a047"
  },
  "semico-8ff0": {
    "label": "Semico 方案 2.4 Wireless Device 键盘（1A2C:8FF0）",
    "vendor": "Semico 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "semico-keyboard",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "8FF0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Semico 方案 2.4 Wireless Device 键盘（1A2C:8FF0） 2.4 Wireless Device 1A2C 8FF0",
    "id": "semico-8ff0"
  },
  "msi-versa-300-wireless": {
    "label": "微星 MSI VERSA 300 WIRELESS 鼠标",
    "vendor": "微星 MSI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "semico-keyboard",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "CBE2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "微星 MSI VERSA 300 WIRELESS 鼠标 0DB0 CBE2",
    "id": "msi-versa-300-wireless"
  },
  "lenovo-mk9-pro": {
    "label": "联想 Lenovo MK9 Pro 鼠标",
    "vendor": "联想 Lenovo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "semico-keyboard",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "61E7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想 Lenovo MK9 Pro 鼠标 17EF 61E7",
    "id": "lenovo-mk9-pro"
  },
  "machenike-l7": {
    "label": "机械师 MACHENIKE L7 Arctic / L7 Mix 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "machenike-l7",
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
    "products": [],
    "keywords": "机械师 MACHENIKE L7 Arctic / L7 Mix 鼠标 248A FF4C 248A FF4E",
    "id": "machenike-l7"
  },
  "p12b-compx-report8-379a-3907": {
    "label": "HATOR Pulsar 3 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3907",
        "wired_pid": ""
      },
      {
        "vid": "379A",
        "pid": "3906",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Pulsar 3 鼠标 HATOR 379A 3907 379A 3906",
    "id": "p12b-compx-report8-379a-3907"
  },
  "p12b-compx-report8-379a-3930": {
    "label": "HATOR Pulsar 4 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3930",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Pulsar 4 鼠标 HATOR 379A 3930",
    "id": "p12b-compx-report8-379a-3930"
  },
  "p12b-compx-report8-379a-0cef": {
    "label": "HATOR Quasar 3 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0CEF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3 鼠标 HATOR 379A 0CEF",
    "id": "p12b-compx-report8-379a-0cef"
  },
  "p12b-compx-report8-379a-3331": {
    "label": "HATOR Quasar 3S PRO 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "3331",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Quasar 3S PRO 鼠标 HATOR 379A 3331",
    "id": "p12b-compx-report8-379a-3331"
  },
  "p12b-compx-report8-379a-a202": {
    "label": "HELLYBERRY HM47 鼠标",
    "vendor": "HELLYBERRY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "A202",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HELLYBERRY HM47 鼠标 HELLYBERRY 379A A202",
    "id": "p12b-compx-report8-379a-a202"
  },
  "p12b-evision-keyboard-3738-00bd": {
    "label": "ENDORFY Celeris 1800 键盘",
    "vendor": "ENDORFY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00BD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY Celeris 1800 键盘 ENDORFY 3738 00BD",
    "id": "p12b-evision-keyboard-3738-00bd"
  },
  "p12b-evision-keyboard-3738-00c1": {
    "label": "ENDORFY Thock V2 TKL Wireless 键盘",
    "vendor": "ENDORFY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00C1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY Thock V2 TKL Wireless 键盘 ENDORFY 3738 00C1",
    "id": "p12b-evision-keyboard-3738-00c1"
  },
  "p12b-evision-keyboard-3738-00c3": {
    "label": "ENDORFY Thock V2 Compact Wireless 键盘",
    "vendor": "ENDORFY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00C3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY Thock V2 Compact Wireless 键盘 ENDORFY 3738 00C3",
    "id": "p12b-evision-keyboard-3738-00c3"
  },
  "p12b-evision-keyboard-3738-00c5": {
    "label": "ENDORFY Thock V2 75% Wireless 键盘",
    "vendor": "ENDORFY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00C5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY Thock V2 75% Wireless 键盘 ENDORFY 3738 00C5",
    "id": "p12b-evision-keyboard-3738-00c5"
  },
  "p12b-evision-keyboard-3738-00c7": {
    "label": "ENDORFY Thock V2 Wireless 键盘",
    "vendor": "ENDORFY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "3738",
        "pid": "00C7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY Thock V2 Wireless 键盘 ENDORFY 3738 00C7",
    "id": "p12b-evision-keyboard-3738-00c7"
  },
  "p12b-compx-report8-25aa-400f": {
    "label": "飞利浦 Philips Evnia 8K 鼠标",
    "vendor": "飞利浦 Philips",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "400F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞利浦 Philips Evnia 8K 鼠标 25AA 400F",
    "id": "p12b-compx-report8-25aa-400f"
  },
  "p12b-atk-vxe-nordic54-373b-11dc": {
    "label": "艾泰克 ATK / 威界 VXE NK 鼠标（373B:11DC）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11DC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK / 威界 VXE NK 鼠标（373B:11DC） ATK / VXE NK mouse 373B 11DC",
    "id": "p12b-atk-vxe-nordic54-373b-11dc"
  },
  "p12b-atk-vxe-nordic54-373b-12cd": {
    "label": "艾泰克 ATK / 威界 VXE 无线鼠标（373B:12CD）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12CD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK / 威界 VXE 无线鼠标（373B:12CD） ATK / VXE wireless mouse 373B 12CD",
    "id": "p12b-atk-vxe-nordic54-373b-12cd"
  },
  "p12b-atk-vxe-nordic54-373b-11db": {
    "label": "艾泰克 ATK A9 PRO MAX 2.0 NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11DB",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1264",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 PRO MAX 2.0 NK 鼠标 373B 11DB 1264",
    "id": "p12b-atk-vxe-nordic54-373b-11db"
  },
  "p12b-atk-vxe-nordic54-373b-1224": {
    "label": "艾泰克 ATK A9 PLUS 2.0 NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1224",
        "wired_pid": ""
      },
      {
        "vid": "373B",
        "pid": "1263",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 PLUS 2.0 NK 鼠标 373B 1224 1263",
    "id": "p12b-atk-vxe-nordic54-373b-1224"
  },
  "p12b-atk-vxe-nordic54-373b-1223": {
    "label": "艾泰克 ATK A9 2.0 NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1223",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 2.0 NK 鼠标 373B 1223",
    "id": "p12b-atk-vxe-nordic54-373b-1223"
  },
  "p12b-atk-vxe-nordic54-373b-1305": {
    "label": "艾泰克 ATK A9 3.0 NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1305",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 3.0 NK 鼠标 373B 1305",
    "id": "p12b-atk-vxe-nordic54-373b-1305"
  },
  "p12b-atk-vxe-nordic54-373b-1312": {
    "label": "艾泰克 ATK PHANTOM ULTIMATE 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1312",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK PHANTOM ULTIMATE 鼠标 373B 1312",
    "id": "p12b-atk-vxe-nordic54-373b-1312"
  },
  "p12b-atk-vxe-nordic54-373b-12dc": {
    "label": "威界 VXE R1 SE+ 鼠标（373B:12DC）",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12DC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "威界 VXE R1 SE+ 鼠标（373B:12DC） 373B 12DC",
    "id": "p12b-atk-vxe-nordic54-373b-12dc"
  },
  "p12b-feature-0x83-generic-3662-2004": {
    "label": "PWNage StormBreaker Max CF 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "2003",
        "wired_pid": "2004"
      }
    ],
    "products": [],
    "keywords": "PWNage StormBreaker Max CF 鼠标 3662 2003 2004",
    "id": "p12b-feature-0x83-generic-3662-2004"
  },
  "p12b-feature-0x83-generic-3662-2006": {
    "label": "PWNage Trinity CF 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "2005",
        "wired_pid": "2006"
      }
    ],
    "products": [],
    "keywords": "PWNage Trinity CF 鼠标 3662 2005 2006",
    "id": "p12b-feature-0x83-generic-3662-2006"
  },
  "p12b-feature-0x83-generic-2022-2865": {
    "label": "雷神 THUNDEROBOT ML903 鼠标（2022:2865）",
    "vendor": "雷神 THUNDEROBOT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "雷神 THUNDEROBOT ML903 鼠标（2022:2865） ThundeRobot ML903 2022 2865 2869 2867",
    "id": "p12b-feature-0x83-generic-2022-2865"
  },
  "p12b-feature-0x83-generic-2023-f006": {
    "label": "达摩鲨 Darmoshark 4K 无线鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "2023",
        "pid": "F006",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark 4K 无线鼠标 4K dock mouse 2023 F006",
    "id": "p12b-feature-0x83-generic-2023-f006"
  },
  "p12b-feature-0x83-generic-2023-f038": {
    "label": "Noir M2 Pro 鼠标",
    "vendor": "Noir",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "2023",
        "pid": "F038",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Noir M2 Pro 鼠标 Noir 2023 F038",
    "id": "p12b-feature-0x83-generic-2023-f038"
  },
  "p12b-waizowl-ogm-1915-07a3": {
    "label": "WAIZOWL OGM Cloud XS 鼠标",
    "vendor": "WAIZOWL",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "07A3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WAIZOWL OGM Cloud XS 鼠标 WAIZOWL 1915 07A3",
    "id": "p12b-waizowl-ogm-1915-07a3"
  },
  "p12b-waizowl-ogm-1915-0805": {
    "label": "达摩鲨 Darmoshark M3 ULTRA 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0805",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 ULTRA 鼠标 1915 0805",
    "id": "p12b-waizowl-ogm-1915-0805"
  },
  "p12b-waizowl-ogm-1915-0801": {
    "label": "达摩鲨 Darmoshark 无线鼠标（1915:0801）",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0801",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark 无线鼠标（1915:0801） 1915 0801",
    "id": "p12b-waizowl-ogm-1915-0801"
  },
  "p12b-waizowl-ogm-1915-073a": {
    "label": "达摩鲨 Darmoshark M3 PRO MAX 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "073A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 PRO MAX 鼠标 1915 073A",
    "id": "p12b-waizowl-ogm-1915-073a"
  },
  "p12b-waizowl-ogm-1915-073e": {
    "label": "达摩鲨 Darmoshark M3 Micro Pro 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "073E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 Micro Pro 鼠标 1915 073E",
    "id": "p12b-waizowl-ogm-1915-073e"
  },
  "p12b-waizowl-ogm-1915-0809": {
    "label": "达摩鲨 Darmoshark M3 Micro V2 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0809",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 Micro V2 鼠标 1915 0809",
    "id": "p12b-waizowl-ogm-1915-0809"
  },
  "p12b-waizowl-ogm-1915-080c": {
    "label": "Orbital Pathfinder 1A 鼠标",
    "vendor": "Orbital",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "080C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Orbital Pathfinder 1A 鼠标 Orbital 1915 080C",
    "id": "p12b-waizowl-ogm-1915-080c"
  },
  "p12b-waizowl-ogm-1915-0810": {
    "label": "万灵竞记 WLmouse Beast One Pro 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0810",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast One Pro 鼠标 1915 0810",
    "id": "p12b-waizowl-ogm-1915-0810"
  },
  "p12b-waizowl-ogm-1915-074e": {
    "label": "HM420 鼠标",
    "vendor": "其他",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "074E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HM420 鼠标 WAIZOWL / 达尔优 1915 074E",
    "id": "p12b-waizowl-ogm-1915-074e"
  },
  "p12b-waizowl-ogm-1915-0724": {
    "label": "Lethal Gaming Gear LA-1 鼠标",
    "vendor": "Lethal Gaming Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "0724",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lethal Gaming Gear LA-1 鼠标 Lethal Gaming Gear 1915 0724",
    "id": "p12b-waizowl-ogm-1915-0724"
  },
  "p12b-waizowl-ogm-1915-3301": {
    "label": "TRIAINA 8K 鼠标",
    "vendor": "TRIAINA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "3301",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "TRIAINA 8K 鼠标 TRIAINA 1915 3301",
    "id": "p12b-waizowl-ogm-1915-3301"
  },
  "p12b-raigor-mouse-32c2-0018": {
    "label": "Fantech Raigor 通用 2.4G 鼠标",
    "vendor": "Fantech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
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
        "pid": "3501",
        "wired_pid": ""
      },
      {
        "vid": "1956",
        "pid": "3005",
        "wired_pid": ""
      },
      {
        "vid": "3938",
        "pid": "1283",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Fantech Raigor 通用 2.4G 鼠标 32C2 0018 32C2 0012 32C2 0025 32C2 FF00 1EA7 0169 1EA7 0067 1EA7 0002 276D 3501 1956 3005 3938 1283",
    "id": "p12b-raigor-mouse-32c2-0018"
  },
  "p12b-evision-keyboard-379a-0903": {
    "label": "HATOR Icefall Mecha TKL 键盘",
    "vendor": "HATOR",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "0903",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Icefall Mecha TKL 键盘 HATOR 379A 0903",
    "id": "p12b-evision-keyboard-379a-0903"
  },
  "p12b-raigor-mouse-276d-1101": {
    "label": "HyeKu 键盘",
    "vendor": "HyeKu",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "276D",
        "pid": "1101",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyeKu 键盘 276D 1101",
    "id": "p12b-raigor-mouse-276d-1101"
  },
  "p12b-raigor-mouse-276d-3507": {
    "label": "惠普 HP Engineer 1 鼠标",
    "vendor": "惠普 HP",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "276D",
        "pid": "3507",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "惠普 HP Engineer 1 鼠标 276D 3507",
    "id": "p12b-raigor-mouse-276d-3507"
  },
  "p12b-raigor-mouse-276d-2068": {
    "label": "Vandrox Rush 鼠标",
    "vendor": "Vandrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "276D",
        "pid": "2068",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Vandrox Rush 鼠标 Vandrox 276D 2068",
    "id": "p12b-raigor-mouse-276d-2068"
  },
  "p12b-raigor-mouse-276d-1902": {
    "label": "Rexus QZ10 鼠标",
    "vendor": "Rexus",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "276D",
        "pid": "1902",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Rexus QZ10 鼠标 Rexus 276D 1902",
    "id": "p12b-raigor-mouse-276d-1902"
  },
  "p12b-raigor-mouse-09da-0025": {
    "label": "双飞燕 A4Tech 无线鼠标（09DA:0025）",
    "vendor": "双飞燕 A4Tech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "09DA",
        "pid": "0025",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "双飞燕 A4Tech 无线鼠标（09DA:0025） A4Tech wireless device 09DA 0025",
    "id": "p12b-raigor-mouse-09da-0025"
  },
  "p12b-raigor-mouse-2b89-0043": {
    "label": "绿联 UGREEN 无线鼠标（2B89:0043）",
    "vendor": "绿联 UGREEN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "2B89",
        "pid": "0043",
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
      }
    ],
    "products": [],
    "keywords": "绿联 UGREEN 无线鼠标（2B89:0043） 2B89 0043 0912 6206",
    "id": "p12b-raigor-mouse-2b89-0043"
  },
  "p12b-raigor-mouse-2b89-6209": {
    "label": "绿联 UGREEN MU006 鼠标",
    "vendor": "绿联 UGREEN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "2B89",
        "pid": "6209",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "绿联 UGREEN MU006 鼠标 2B89 6209",
    "id": "p12b-raigor-mouse-2b89-6209"
  },
  "p12b-raigor-mouse-03f0-6341": {
    "label": "惠普 HP 330 Combo 鼠标",
    "vendor": "惠普 HP",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "6341",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "惠普 HP 330 Combo 鼠标 03F0 6341",
    "id": "p12b-raigor-mouse-03f0-6341"
  },
  "p12b-raigor-mouse-03f0-6241": {
    "label": "惠普 HP 150 无线鼠标",
    "vendor": "惠普 HP",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "6241",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "惠普 HP 150 无线鼠标 03F0 6241",
    "id": "p12b-raigor-mouse-03f0-6241"
  },
  "p12b-raigor-mouse-03f0-0066": {
    "label": "惠普 HP M290 鼠标",
    "vendor": "惠普 HP",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0066",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "惠普 HP M290 鼠标 03F0 0066",
    "id": "p12b-raigor-mouse-03f0-0066"
  },
  "p12b-raigor-mouse-145f-0326": {
    "label": "Trust GXT 929 HELOX 鼠标",
    "vendor": "Trust",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "0326",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Trust GXT 929 HELOX 鼠标 Trust 145F 0326",
    "id": "p12b-raigor-mouse-145f-0326"
  },
  "p12b-raigor-mouse-145f-0343": {
    "label": "Trust VAIYA 键盘",
    "vendor": "Trust",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "0343",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Trust VAIYA 键盘 145F 0343",
    "id": "p12b-raigor-mouse-145f-0343"
  },
  "p12b-raigor-mouse-17ef-6242": {
    "label": "联想 Lenovo KN210 鼠标",
    "vendor": "联想 Lenovo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "6242",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想 Lenovo KN210 鼠标 17EF 6242",
    "id": "p12b-raigor-mouse-17ef-6242"
  },
  "p12b-raigor-mouse-046a-c124": {
    "label": "樱桃 CHERRY MW 2300 鼠标",
    "vendor": "樱桃 CHERRY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "C124",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MW 2300 鼠标 046A C124",
    "id": "p12b-raigor-mouse-046a-c124"
  },
  "p12b-raigor-mouse-056e-10ad": {
    "label": "ELECOM Silent 键盘",
    "vendor": "ELECOM",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "056E",
        "pid": "10AD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ELECOM Silent 键盘 056E 10AD",
    "id": "p12b-raigor-mouse-056e-10ad"
  },
  "p12b-raigor-mouse-056e-01c8": {
    "label": "ELECOM Precisionist 鼠标",
    "vendor": "ELECOM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "056E",
        "pid": "01C8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ELECOM Precisionist 鼠标 ELECOM 056E 01C8",
    "id": "p12b-raigor-mouse-056e-01c8"
  },
  "p12b-raigor-mouse-3285-0f04": {
    "label": "Nacon GM-190 鼠标",
    "vendor": "Nacon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "3285",
        "pid": "0F04",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Nacon GM-190 鼠标 Nacon 3285 0F04",
    "id": "p12b-raigor-mouse-3285-0f04"
  },
  "p12b-raigor-mouse-3044-eac6": {
    "label": "米物 MIIIW 无线鼠标（3044:EAC6）",
    "vendor": "米物 MIIIW",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "3044",
        "pid": "EAC6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "米物 MIIIW 无线鼠标（3044:EAC6） 3044 EAC6",
    "id": "p12b-raigor-mouse-3044-eac6"
  },
  "p12b-raigor-mouse-2717-5023": {
    "label": "小米 Xiaomi 无线鼠标（2717:5023）",
    "vendor": "小米 Xiaomi",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "2717",
        "pid": "5023",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "小米 Xiaomi 无线鼠标（2717:5023） 2717 5023",
    "id": "p12b-raigor-mouse-2717-5023"
  },
  "p12b-raigor-mouse-339b-4702": {
    "label": "荣耀 HONOR 无线鼠标（339B:4702）",
    "vendor": "荣耀 HONOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "raigor-mouse",
    "known_ids": [
      {
        "vid": "339B",
        "pid": "4702",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "荣耀 HONOR 无线鼠标（339B:4702） 339B 4702",
    "id": "p12b-raigor-mouse-339b-4702"
  },
  "p12b-taidu-tsg809-25aa-2010": {
    "label": "飞利浦 Philips Evnia 鼠标（25AA:2010）",
    "vendor": "飞利浦 Philips",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "2010",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞利浦 Philips Evnia 鼠标 25AA 2010",
    "id": "p12b-taidu-tsg809-25aa-2010"
  },
  "p12b-taidu-tsg809-04e8-7021": {
    "label": "Armaggeddon GMK-100 鼠标",
    "vendor": "Armaggeddon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "04E8",
        "pid": "7021",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Armaggeddon GMK-100 鼠标 Armaggeddon 04E8 7021",
    "id": "p12b-taidu-tsg809-04e8-7021"
  },
  "p12b-taidu-tsg809-a8a6-3353": {
    "label": "Firewing K81 鼠标",
    "vendor": "Firewing",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "A8A6",
        "pid": "3353",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Firewing K81 鼠标 Firewing A8A6 3353",
    "id": "p12b-taidu-tsg809-a8a6-3353"
  },
  "p12b-taidu-tsg809-a8a8-3355": {
    "label": "YJX 方案 无线鼠标（A8A8:3355）",
    "vendor": "YJX 方案",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "A8A8",
        "pid": "3355",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "YJX 方案 无线鼠标（A8A8:3355） A8A8 3355",
    "id": "p12b-taidu-tsg809-a8a8-3355"
  },
  "p12b-taidu-tsg809-a8a4-2266": {
    "label": "黑爵 AJAZZ 无线鼠标（A8A4:2266）",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "A8A4",
        "pid": "2266",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ 无线鼠标（A8A4:2266） A8A4 2266",
    "id": "p12b-taidu-tsg809-a8a4-2266"
  },
  "p12b-taidu-tsg809-1209-3a88": {
    "label": "EXX 8K 鼠标",
    "vendor": "EXX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "1209",
        "pid": "3A88",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EXX 8K 鼠标 1209 3A88",
    "id": "p12b-taidu-tsg809-1209-3a88"
  },
  "p12b-taidu-tsg809-1209-5a87": {
    "label": "前行者 EWEADN 8K 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "taidu-tsg809",
    "known_ids": [
      {
        "vid": "1209",
        "pid": "5A87",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "前行者 EWEADN 8K 鼠标 1209 5A87",
    "id": "p12b-taidu-tsg809-1209-5a87"
  },
  "p12b-feature-0x83-generic-35ab-0004": {
    "label": "Higround 无线鼠标",
    "vendor": "Higround",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "35AB",
        "pid": "0004",
        "wired_pid": ""
      },
      {
        "vid": "35AB",
        "pid": "0005",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Higround 无线鼠标 35AB 0004 0005",
    "id": "p12b-feature-0x83-generic-35ab-0004"
  },
  "p12b-feature-0x83-generic-3842-2402": {
    "label": "EVGA X20 鼠标",
    "vendor": "EVGA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3842",
        "pid": "2402",
        "wired_pid": ""
      },
      {
        "vid": "3842",
        "pid": "2420",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EVGA X20 鼠标 EVGA 3842 2402 3842 2420",
    "id": "p12b-feature-0x83-generic-3842-2402"
  },
  "p12b-mchose-v9-headset-0d8c-0343": {
    "label": "迈从 MCHOSE V9 PRO 耳机（C-Media 通道）",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "0343",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE V9 PRO 耳机（C-Media 通道） 0D8C 0343",
    "id": "p12b-mchose-v9-headset-0d8c-0343"
  },
  "p12b-mchose-v9-headset-0d8c-05c7": {
    "label": "迈从 MCHOSE G9 PRO 耳机（C-Media 通道）",
    "vendor": "迈从 MCHOSE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "mchose-v9-headset",
    "known_ids": [
      {
        "vid": "0D8C",
        "pid": "05C7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE G9 PRO 耳机（C-Media 通道） 0D8C 05C7",
    "id": "p12b-mchose-v9-headset-0d8c-05c7"
  },
  "p12b-hecate-g5-max-35bb-a008": {
    "label": "漫步者 HECATE G5 Wireless 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A008",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G5 Wireless 耳机 35BB A008",
    "id": "p12b-hecate-g5-max-35bb-a008"
  },
  "p12b-hecate-g5-max-35bb-a239": {
    "label": "漫步者 HECATE G2 Max Wireless 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A239",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G2 Max Wireless 耳机 35BB A239",
    "id": "p12b-hecate-g5-max-35bb-a239"
  },
  "p12b-hecate-g5-max-35bb-a213": {
    "label": "漫步者 HECATE AIR 3 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A213",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE AIR 3 耳机 35BB A213",
    "id": "p12b-hecate-g5-max-35bb-a213"
  },
  "p12b-hecate-g5-max-35bb-a220": {
    "label": "漫步者 HECATE G3 Wireless 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A220",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G3 Wireless 耳机 35BB A220",
    "id": "p12b-hecate-g5-max-35bb-a220"
  },
  "p12b-hecate-g5-max-35bb-a221": {
    "label": "漫步者 HECATE GX05 Master 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A221",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE GX05 Master 耳机 35BB A221",
    "id": "p12b-hecate-g5-max-35bb-a221"
  },
  "p12b-hecate-g5-max-35bb-a250": {
    "label": "漫步者 HECATE SX50 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-g5-max",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A250",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE SX50 耳机 35BB A250",
    "id": "p12b-hecate-g5-max-35bb-a250"
  },
  "p12b-atk-vxe-nordic54-373b-129e": {
    "label": "艾泰克 ATK ZERO+ 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "129E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK ZERO+ 鼠标 373B 129E",
    "id": "p12b-atk-vxe-nordic54-373b-129e"
  },
  "p12b-waizowl-ogm-0db0-e52e": {
    "label": "微星 MSI VERSA WIRELESS MLG 鼠标",
    "vendor": "微星 MSI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "E52E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "微星 MSI VERSA WIRELESS MLG 鼠标 0DB0 E52E",
    "id": "p12b-waizowl-ogm-0db0-e52e"
  },
  "p12b-lamzu-maya-x-37b0-0048": {
    "label": "兰族 LAMZU Orbital 8K 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0048",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Orbital 8K 鼠标 37B0 0048",
    "id": "p12b-lamzu-maya-x-37b0-0048"
  },
  "p12b-lamzu-maya-x-37b0-0005": {
    "label": "兰族 LAMZU Tachi 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Tachi 鼠标 37B0 0005 000B 000C",
    "id": "p12b-lamzu-maya-x-37b0-0005"
  },
  "p12b-lamzu-maya-x-37b0-001c": {
    "label": "兰族 LAMZU Tachi Lite 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "001C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "001E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Tachi Lite 鼠标 37B0 001C 001E",
    "id": "p12b-lamzu-maya-x-37b0-001c"
  },
  "p12b-lamzu-maya-x-37b0-0011": {
    "label": "兰族 LAMZU Maya 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Maya 鼠标 37B0 0011 0013 0015 003C",
    "id": "p12b-lamzu-maya-x-37b0-0011"
  },
  "p12b-lamzu-maya-x-37b0-002c": {
    "label": "兰族 LAMZU Maya M 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "002C",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0052",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Maya M 鼠标 37B0 002C 0052",
    "id": "p12b-lamzu-maya-x-37b0-002c"
  },
  "p12b-lamzu-maya-x-37b0-0017": {
    "label": "兰族 LAMZU Thorn 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Thorn 鼠标 37B0 0017 0019 001B",
    "id": "p12b-lamzu-maya-x-37b0-0017"
  },
  "p12b-lamzu-maya-x-37b0-0021": {
    "label": "兰族 LAMZU Thorn V2 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Thorn V2 鼠标 37B0 0021 0023 0030 0032 0040",
    "id": "p12b-lamzu-maya-x-37b0-0021"
  },
  "p12b-lamzu-maya-x-37b0-0025": {
    "label": "兰族 LAMZU Atlantis OG Champion 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0025",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0027",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Atlantis OG Champion 鼠标 37B0 0025 0027",
    "id": "p12b-lamzu-maya-x-37b0-0025"
  },
  "p12b-lamzu-maya-x-37b0-0028": {
    "label": "兰族 LAMZU Atlantis Mini 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Atlantis Mini 鼠标 37B0 0028 002A 002B 003E 003F",
    "id": "p12b-lamzu-maya-x-37b0-0028"
  },
  "p12b-lamzu-maya-x-37b0-0042": {
    "label": "兰族 LAMZU Orcus 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0042",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Orcus 鼠标 37B0 0042",
    "id": "p12b-lamzu-maya-x-37b0-0042"
  },
  "p12b-lamzu-maya-x-37b0-0056": {
    "label": "兰族 LAMZU Orcus V2 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0056",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Orcus V2 鼠标 37B0 0056",
    "id": "p12b-lamzu-maya-x-37b0-0056"
  },
  "p12b-lamzu-maya-x-37b0-0046": {
    "label": "兰族 LAMZU Mini 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0046",
        "wired_pid": ""
      },
      {
        "vid": "37B0",
        "pid": "0054",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Mini 鼠标 37B0 0046 0054",
    "id": "p12b-lamzu-maya-x-37b0-0046"
  },
  "p12b-lamzu-maya-x-37b0-0058": {
    "label": "兰族 LAMZU LX11 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "0058",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU LX11 鼠标 37B0 0058",
    "id": "p12b-lamzu-maya-x-37b0-0058"
  },
  "p12b-lamzu-maya-x-37b0-005a": {
    "label": "兰族 LAMZU Inca V2 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-maya-x",
    "known_ids": [
      {
        "vid": "37B0",
        "pid": "005A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "兰族 LAMZU Inca V2 鼠标 37B0 005A",
    "id": "p12b-lamzu-maya-x-37b0-005a"
  },
  "p12b-atk-n9v2-ultimate-373b-12d4": {
    "label": "艾泰克 ATK N9 V2 PRO 耳机",
    "vendor": "艾泰克 ATK",
    "icon": "headset",
    "link": "2.4G",
    "profile": "atk-n9v2-ultimate",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12D4",
        "wired_pid": "12D3"
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK N9 V2 PRO 耳机 373B 12D3 12D4",
    "id": "p12b-atk-n9v2-ultimate-373b-12d4"
  },
  "p12b-atk-n9v2-ultimate-10d6-0016": {
    "label": "威界 VXE V1 耳机（10D6:0016）",
    "vendor": "威界 VXE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "atk-n9v2-ultimate",
    "known_ids": [
      {
        "vid": "10D6",
        "pid": "0016",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "威界 VXE V1 耳机（10D6:0016） 10D6 0016",
    "id": "p12b-atk-n9v2-ultimate-10d6-0016"
  },
  "p12b-atk-vxe-nordic54-373b-133f": {
    "label": "威界 VXE R1 SE+ 鼠标（1K 接收器）",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "133F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "威界 VXE R1 SE+ 鼠标（1K 接收器） 威界 VXE 373B 133F",
    "id": "p12b-atk-vxe-nordic54-373b-133f"
  },
  "p12b-compx-report8-373b-11fe": {
    "label": "艾泰克 ATK A9 Ultra Max 2.0 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "11FE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 Ultra Max 2.0 鼠标 艾泰克 ATK 373B 11FE",
    "id": "p12b-compx-report8-373b-11fe"
  },
  "p12b-hyperx-pulsefire-haste2-03f0-0cbd": {
    "label": "极度未知 HyperX Pulsefire Haste 2 Pro 鼠标",
    "vendor": "极度未知 HyperX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hyperx-pulsefire-haste2",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0CBD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "极度未知 HyperX Pulsefire Haste 2 Pro 鼠标 极度未知 HyperX 03F0 0CBD",
    "id": "p12b-hyperx-pulsefire-haste2-03f0-0cbd"
  },
  "p12b-hyperx-pulsefire-haste2-03f0-0da0": {
    "label": "极度未知 HyperX Pulsefire Haste 2 Mini 鼠标",
    "vendor": "极度未知 HyperX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hyperx-pulsefire-haste2",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0DA0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "极度未知 HyperX Pulsefire Haste 2 Mini 鼠标 极度未知 HyperX 03F0 0DA0",
    "id": "p12b-hyperx-pulsefire-haste2-03f0-0da0"
  },
  "p12b-endgame-gear-3367-1960": {
    "label": "Endgame Gear XM2we 鼠标",
    "vendor": "Endgame Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "endgame-gear",
    "known_ids": [
      {
        "vid": "3367",
        "pid": "1960",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Endgame Gear XM2we 鼠标 Endgame Gear 3367 1960",
    "id": "p12b-endgame-gear-3367-1960"
  },
  "p12b-roccat-kone-xp-air-10f5-5017": {
    "label": "ROCCAT 冰豹 Kone XP Air 鼠标（Turtle Beach 接收器）",
    "vendor": "ROCCAT 冰豹",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "roccat-kone-xp-air",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "5017",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ROCCAT 冰豹 Kone XP Air 鼠标（Turtle Beach 接收器） 10F5 5017",
    "id": "p12b-roccat-kone-xp-air-10f5-5017"
  },
  "p12b-ninjutso-sora-v2-1915-ae8a": {
    "label": "Ninjutso Sora V2 8K 鼠标",
    "vendor": "Ninjutso",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ninjutso-sora-v2",
    "known_ids": [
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
    "products": [],
    "keywords": "Ninjutso Sora V2 8K 鼠标 Ninjutso 1915 AE8A 1915 AE8C 1915 AE12 1915 AE14 1915 AE16",
    "id": "p12b-ninjutso-sora-v2-1915-ae8a"
  },
  "p12b-niceboy-zircon-248a-fa02": {
    "label": "Niceboy MW400 鼠标",
    "vendor": "Niceboy",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "niceboy-zircon",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FA02",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Niceboy MW400 鼠标 Niceboy 248A FA02",
    "id": "p12b-niceboy-zircon-248a-fa02"
  },
  "p12b-delux-inphic-passive-1d57-fa55": {
    "label": "Xenta / 多彩 / 英菲克 2.4G 通用鼠标（FA55 接收器）",
    "vendor": "多彩 / 英菲克",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "Xenta / 多彩 / 英菲克 2.4G 通用鼠标（FA55 接收器） 1D57 FA55 2155 2015",
    "id": "p12b-delux-inphic-passive-1d57-fa55"
  },
  "p12b-evision-keyboard-320f-50c3": {
    "label": "AZIO / ENDORFY / HATOR EVision 键盘",
    "vendor": "Evision 方案",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "evision-keyboard",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "50C3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AZIO / ENDORFY / HATOR EVision 键盘 Evision 方案 320F 50C3",
    "id": "p12b-evision-keyboard-320f-50c3"
  },
  "evision-huawei-cd26se": {
    "label": "华为 HUAWEI Mouse CD26 SE 鼠标",
    "vendor": "华为 HUAWEI",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-mouse",
    "known_ids": [
      {
        "vid": "12D1",
        "pid": "10D1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华为 HUAWEI Mouse CD26 SE 鼠标 华为 HUAWEI 12D1 10D1",
    "id": "evision-huawei-cd26se"
  },
  "evision-aula-x9-ultra": {
    "label": "狼蛛 AULA X9 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-mouse",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22B6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X9 Ultra 鼠标 狼蛛 AULA 320F 22B6",
    "id": "evision-aula-x9-ultra"
  },
  "evision-3662-0002": {
    "label": "无线游戏鼠标（Evision 方案）",
    "vendor": "其他",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "evision-mouse",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "0002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "无线游戏鼠标（Evision 方案） 其他 3662 0002",
    "id": "evision-3662-0002"
  },
  "asus-rog-azoth-cable": {
    "label": "华硕 ROG Azoth 夜魔 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth 夜魔 键盘 0B05 1A83 1A85 无线键盘 0B05 1ACE",
    "id": "asus-rog-azoth-cable"
  },
  "asus-rog-azoth-96-he": {
    "label": "华硕 ROG Azoth 96 HE 夜魔 96 HE 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth 96 HE 夜魔 96 HE 键盘 0B05 1C10 1C12 1EC3 0B05 1ACE",
    "id": "asus-rog-azoth-96-he"
  },
  "glorious-model-i2-wireless": {
    "label": "奥丁 Glorious Model I 2 Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-i2-passive",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "821D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model I 2 Wireless 鼠标 奥丁 Glorious 093A 821D",
    "id": "glorious-model-i2-wireless"
  },
  "glorious-model-o2-wireless": {
    "label": "奥丁 Glorious Model O 2 Wireless 鼠标（093A:822D）",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-i2-passive",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "822D",
        "wired_pid": ""
      },
      {
        "vid": "093A",
        "pid": "822A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O 2 Wireless 鼠标（093A:822D） 奥丁 Glorious 093A 822D 822A",
    "id": "glorious-model-o2-wireless"
  },
  "glorious-model-d2-wireless": {
    "label": "奥丁 Glorious Model D 2 Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-i2-passive",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "824D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model D 2 Wireless 鼠标 奥丁 Glorious 093A 824D",
    "id": "glorious-model-d2-wireless"
  },
  "glorious-model-o2-mini-wireless": {
    "label": "奥丁 Glorious Model O 2 Mini Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-i2-passive",
    "known_ids": [
      {
        "vid": "093A",
        "pid": "826D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O 2 Mini Wireless 鼠标 奥丁 Glorious 093A 826D",
    "id": "glorious-model-o2-mini-wireless"
  },
  "aula-hero68-xs": {
    "label": "狼蛛 AULA HERO 68 XS 键盘（有线）",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-hero68-xs",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "103E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA HERO 68 XS 键盘（有线） 狼蛛 AULA 372E 103E",
    "id": "aula-hero68-xs"
  },
  "p12f-compx-report8-14a5-c018": {
    "label": "iRocks M49R 鼠标",
    "vendor": "iRocks",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "14A5",
        "pid": "C018",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "iRocks M49R 鼠标 iRocks 14A5 C018",
    "id": "p12f-compx-report8-14a5-c018"
  },
  "p12f-compx-report8-260d-1026": {
    "label": "达尔优 DAREU EM901 2.4G 接收器",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1026",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU EM901 2.4G 接收器 达尔优 DAREU 260D 1026",
    "id": "p12f-compx-report8-260d-1026"
  },
  "p12f-compx-report8-260d-2013": {
    "label": "达尔优 DAREU EH755 耳机",
    "vendor": "达尔优 DAREU",
    "icon": "headset",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "2013",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU EH755 耳机 达尔优 DAREU 260D 2013",
    "id": "p12f-compx-report8-260d-2013"
  },
  "p12f-compx-report8-292b-f112": {
    "label": "Studio Pro WHG03P 鼠标",
    "vendor": "Studio Pro",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "292B",
        "pid": "F112",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Studio Pro WHG03P 鼠标 Studio Pro 292B F112",
    "id": "p12f-compx-report8-292b-f112"
  },
  "p12f-compx-report8-3299-0074": {
    "label": "ENDORFY 2.4G 无线接收器",
    "vendor": "ENDORFY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3299",
        "pid": "0074",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ENDORFY 2.4G 无线接收器 ENDORFY 3299 0074",
    "id": "p12f-compx-report8-3299-0074"
  },
  "p12f-compx-report8-3299-5406": {
    "label": "SPC Gear LIX Plus Wireless 鼠标",
    "vendor": "SPC Gear",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3299",
        "pid": "5406",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SPC Gear LIX Plus Wireless 鼠标 SPC Gear 3299 5406",
    "id": "p12f-compx-report8-3299-5406"
  },
  "p12f-compx-report8-3554-fd01": {
    "label": "联想拯救者 Legion R360 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FD01",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion R360 鼠标 联想 拯救者 3554 FD01",
    "id": "p12f-compx-report8-3554-fd01"
  },
  "p12f-compx-report8-3554-fd13": {
    "label": "Carbon Wireless 鼠标",
    "vendor": "其他",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FD13",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Carbon Wireless 鼠标 其他 3554 FD13",
    "id": "p12f-compx-report8-3554-fd13"
  },
  "p12f-compx-report8-373b-1017": {
    "label": "艾泰克 ATK X1 Pro Max 鼠标（有线）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1017",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK X1 Pro Max 鼠标（有线） 艾泰克 ATK 373B 1017",
    "id": "p12f-compx-report8-373b-1017"
  },
  "p12f-compx-report8-373b-104b": {
    "label": "艾泰克 ATK MAD R+ 鼠标（有线）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "104B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK MAD R+ 鼠标（有线） 艾泰克 ATK 373B 104B",
    "id": "p12f-compx-report8-373b-104b"
  },
  "p12f-compx-report8-373b-1115": {
    "label": "艾泰克 ATK A9 Plus NK 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1115",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 Plus NK 鼠标 艾泰克 ATK 373B 1115",
    "id": "p12f-compx-report8-373b-1115"
  },
  "p12f-compx-report8-373b-129d": {
    "label": "艾泰克 ATK F1 V3 LEVIATAN+ 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "129D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK F1 V3 LEVIATAN+ 鼠标 艾泰克 ATK 373B 129D",
    "id": "p12f-compx-report8-373b-129d"
  },
  "p12f-compx-report8-373b-12cc": {
    "label": "艾泰克 ATK 8K 接收器-H 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "12CC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK 8K 接收器-H 鼠标 艾泰克 ATK 373B 12CC",
    "id": "p12f-compx-report8-373b-12cc"
  },
  "p12f-compx-report8-33e4-2619": {
    "label": "游狼 G-Wolves HTX Mini Asym 鼠标（有线）",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "2619",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "G-Wolves HTX Mini Asym 鼠标（有线） 游狼 G-Wolves 33E4 2619",
    "id": "p12f-compx-report8-33e4-2619"
  },
  "p12f-compx-report8-33e4-5618": {
    "label": "游狼 G-Wolves HTXU 鼠标（有线）",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5618",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "G-Wolves HTXU 鼠标（有线） 游狼 G-Wolves 33E4 5618",
    "id": "p12f-compx-report8-33e4-5618"
  },
  "p12f-compx-report8-3554-f511": {
    "label": "CompX 2.4G 有线鼠标（F511）",
    "vendor": "CompX 公版",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F511",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CompX 2.4G 有线鼠标（F511） CompX 公版 3554 F511",
    "id": "p12f-compx-report8-3554-f511"
  },
  "p12f-compx-report8-3554-f515": {
    "label": "Cougar Revenger Pro 8K 鼠标（有线）",
    "vendor": "Cougar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F515",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Cougar Revenger Pro 8K 鼠标（有线） Cougar 3554 F515",
    "id": "p12f-compx-report8-3554-f515"
  },
  "p12f-compx-report8-3554-f522": {
    "label": "Teevolution Terra Pro 系列鼠标",
    "vendor": "Teevolution",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F522",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F5BB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Teevolution Terra Pro 系列鼠标 Teevolution 3554 F522 3554 F5BB",
    "id": "p12f-compx-report8-3554-f522"
  },
  "p12f-compx-report8-3554-f52d": {
    "label": "CompX 2.4G 无线接收器（F52D）",
    "vendor": "CompX 公版",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F52D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CompX 2.4G 无线接收器（F52D） CompX 公版 3554 F52D",
    "id": "p12f-compx-report8-3554-f52d"
  },
  "p12f-compx-report8-3554-f549": {
    "label": "GravaStar Mercury X Pro 鼠标（有线）",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F549",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GravaStar Mercury X Pro 鼠标（有线） GravaStar 3554 F549",
    "id": "p12f-compx-report8-3554-f549"
  },
  "p12f-compx-report8-3554-f575": {
    "label": "GravaStar 鼠标（F575）",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F575",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GravaStar 鼠标（F575） GravaStar 3554 F575",
    "id": "p12f-compx-report8-3554-f575"
  },
  "p12f-compx-report8-3554-f576": {
    "label": "GravaStar 鼠标（有线 F576）",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F576",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GravaStar 鼠标（有线 F576） GravaStar 3554 F576",
    "id": "p12f-compx-report8-3554-f576"
  },
  "p12f-compx-report8-3554-f59a": {
    "label": "ARDOR GAMING Impact PRO 鼠标",
    "vendor": "ARDOR GAMING",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F53C",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "F59A",
        "wired_pid": ""
      }
    ],
    "products": [
      "impact pro"
    ],
    "keywords": "ARDOR GAMING Impact PRO 鼠标（有线） ARDOR GAMING 3554 F59A",
    "id": "p12f-compx-report8-3554-f59a"
  },
  "p12f-compx-report8-3554-f5a9": {
    "label": "玄熊猫 MpandaMouse P1 鼠标（3554:F5A9）",
    "vendor": "玄熊猫 MpandaMouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5A9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "玄熊猫 MpandaMouse P1 鼠标（3554:F5A9） 3554 F5A9",
    "id": "p12f-compx-report8-3554-f5a9"
  },
  "p12f-compx-report8-3554-fb5a": {
    "label": "Red Square Kiro 鼠标",
    "vendor": "Red Square",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB5A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Red Square Kiro 鼠标 Red Square 3554 FB5A",
    "id": "p12f-compx-report8-3554-fb5a"
  },
  "p12f-compx-report8-3554-fb63": {
    "label": "EXX Alpha 6 鼠标",
    "vendor": "EXX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB63",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EXX Alpha 6 鼠标 EXX 3554 FB63",
    "id": "p12f-compx-report8-3554-fb63"
  },
  "p12f-eweadn-s9pro-372e-101c": {
    "label": "机械师 MACHENIKE ML9 MINI 8K 鼠标（有线）",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "101C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE ML9 MINI 8K 鼠标（有线） 机械师 MACHENIKE 372E 101C",
    "id": "p12f-eweadn-s9pro-372e-101c"
  },
  "p12f-eweadn-s9pro-372e-103f": {
    "label": "Royal Kludge RK MG5 鼠标（有线）",
    "vendor": "Royal Kludge / Bytech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "103F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK MG5 鼠标（有线） Royal Kludge / Bytech 372E 103F",
    "id": "p12f-eweadn-s9pro-372e-103f"
  },
  "p12f-eweadn-s9pro-372e-10c5": {
    "label": "IPI PIAO 88 Pro 鼠标（有线）",
    "vendor": "IPI PIAO",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "10C5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IPI PIAO 88 Pro 鼠标（有线） IPI PIAO 372E 10C5",
    "id": "p12f-eweadn-s9pro-372e-10c5"
  },
  "p12f-eweadn-s9pro-374a-a302": {
    "label": "瓦尔基里 Valkyrie M1 Pro 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A302",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie M1 Pro 鼠标（有线） 瓦尔基里 Valkyrie 374A A302",
    "id": "p12f-eweadn-s9pro-374a-a302"
  },
  "p12f-eweadn-s9pro-374a-a305": {
    "label": "瓦尔基里 Valkyrie M2 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A305",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie M2 鼠标（有线） 瓦尔基里 Valkyrie 374A A305",
    "id": "p12f-eweadn-s9pro-374a-a305"
  },
  "p12f-eweadn-s9pro-374a-a307": {
    "label": "瓦尔基里 Valkyrie M2 Pro 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A307",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A308",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie M2 Pro 鼠标（有线） 瓦尔基里 Valkyrie 374A A307 374A A308",
    "id": "p12f-eweadn-s9pro-374a-a307"
  },
  "p12f-eweadn-s9pro-374a-a312": {
    "label": "瓦尔基里 Valkyrie M3 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A312",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A313",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie M3 鼠标（有线） 瓦尔基里 Valkyrie 374A A312 374A A313",
    "id": "p12f-eweadn-s9pro-374a-a312"
  },
  "p12f-eweadn-s9pro-374a-a315": {
    "label": "瓦尔基里 Valkyrie M3 Pro 鼠标（有线）",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A315",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A316",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie M3 Pro 鼠标（有线） 瓦尔基里 Valkyrie 374A A315 374A A316",
    "id": "p12f-eweadn-s9pro-374a-a315"
  },
  "p12f-eweadn-s9pro-331a-503f": {
    "label": "Genesis Zircon 880 Pro 鼠标（有线）",
    "vendor": "Genesis",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9pro",
    "known_ids": [
      {
        "vid": "331A",
        "pid": "503F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Genesis Zircon 880 Pro 鼠标（有线） Genesis 331A 503F",
    "id": "p12f-eweadn-s9pro-331a-503f"
  },
  "p12f-hecate-g3m-38ee-0024": {
    "label": "艾酷 Akko 无线鼠标 8K（38EE:0024）",
    "vendor": "艾酷 Akko",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hecate-g3m",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "0024",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Akko 无线鼠标 8K（38EE:0024） 艾酷 Akko 38EE 0024",
    "id": "p12f-hecate-g3m-38ee-0024"
  },
  "p12f-bytech-20b-keyboard-258a-0148": {
    "label": "Royal Kludge RK-M75 键盘",
    "vendor": "Royal Kludge / Bytech",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "0148",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK-M75 键盘 Royal Kludge / Bytech 258A 0148",
    "id": "p12f-bytech-20b-keyboard-258a-0148"
  },
  "p12f-bytech-20b-keyboard-258a-01e4": {
    "label": "LORGAR KBP70TKLW 键盘",
    "vendor": "LORGAR",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "bytech-20b-keyboard",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "01E4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "LORGAR KBP70TKLW 键盘 LORGAR 258A 01E4",
    "id": "p12f-bytech-20b-keyboard-258a-01e4"
  },
  "p12f-delux-inphic-passive-1d57-211b": {
    "label": "VortexSeries IGNIX F3 Pro 鼠标",
    "vendor": "VortexSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-inphic-passive",
    "known_ids": [
      {
        "vid": "1D57",
        "pid": "211B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VortexSeries IGNIX F3 Pro 鼠标 VortexSeries 1D57 211B",
    "id": "p12f-delux-inphic-passive-1d57-211b"
  },
  "p12f-razer-kraken-v4-1532-0567": {
    "label": "雷蛇 Razer Kraken V4 Pro 耳机（有线）",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-kraken-v4",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0567",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷蛇 Razer Kraken V4 Pro 耳机（有线） 雷蛇 Razer 1532 0567",
    "id": "p12f-razer-kraken-v4-1532-0567"
  },
  "p12f-razer-headset-64b-1532-0a49": {
    "label": "雷蛇 Razer BlackShark V2 Pro (Xbox) 耳机",
    "vendor": "雷蛇 Razer",
    "icon": "headset",
    "link": "2.4G",
    "profile": "razer-headset-64b",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "0A49",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "雷蛇 Razer BlackShark V2 Pro (Xbox) 耳机 雷蛇 Razer 1532 0A49",
    "id": "p12f-razer-headset-64b-1532-0a49"
  },
  "p12f-asus-rog-mouse-0b05-1a24": {
    "label": "华硕 ASUS MD200 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A24",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ASUS MD200 鼠标 华硕 ASUS 0B05 1A24",
    "id": "p12f-asus-rog-mouse-0b05-1a24"
  },
  "p12f-asus-rog-mouse-0b05-1cd3": {
    "label": "华硕 ASUS ProArt Mouse MD301 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1CD3",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1CD5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ASUS ProArt Mouse MD301 鼠标 华硕 ASUS 0B05 1CD3 0B05 1CD5",
    "id": "p12f-asus-rog-mouse-0b05-1cd3"
  },
  "pulsar-xs-1-wired": {
    "id": "pulsar-xs-1-wired",
    "label": "派世 Pulsar XS-1 鼠标（有线）",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3404",
        "wired_pid": ""
      }
    ],
    "products": [
      "xs-1"
    ],
    "keywords": "派世 Pulsar XS-1 鼠标（有线） 派世 Pulsar"
  },
  "pulsar-x2a-v3-wired": {
    "id": "pulsar-x2a-v3-wired",
    "label": "派世 Pulsar X2A v3 鼠标（有线）",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "3710",
        "pid": "3404",
        "wired_pid": ""
      }
    ],
    "products": [
      "x2a v3"
    ],
    "keywords": "派世 Pulsar X2A v3 鼠标（有线） 派世 Pulsar"
  },
  "p12f-waizowl-ogm-1915-072d": {
    "label": "达摩鲨 Darmoshark M3 PRO 鼠标（有线）",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "waizowl-ogm",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "072D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 PRO 鼠标（有线） 达摩鲨 Darmoshark 1915 072D",
    "id": "p12f-waizowl-ogm-1915-072d"
  },
  "p12f-feature-0x83-generic-36a7-a857": {
    "label": "万灵竞记 WLmouse Beast X V2 鼠标（有线）",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A857",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X V2 鼠标（有线） 36A7 A857",
    "id": "p12f-feature-0x83-generic-36a7-a857"
  },
  "p12f-feature-0x83-generic-36a7-a866": {
    "label": "万灵竞记 WLmouse Beast Miao 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A866",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A867",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast Miao 鼠标 36A7 A866 A867",
    "id": "p12f-feature-0x83-generic-36a7-a866"
  },
  "p12f-feature-0x83-generic-36a7-a870": {
    "label": "万灵竞记 WLmouse Beast X Pro 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A870",
        "wired_pid": ""
      },
      {
        "vid": "36A7",
        "pid": "A871",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X Pro 鼠标 36A7 A870 A871",
    "id": "p12f-feature-0x83-generic-36a7-a870"
  },
  "p12f-feature-0x83-generic-36a7-a883": {
    "label": "万灵竞记 WLmouse Beast X 8K 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A883",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "万灵竞记 WLmouse Beast X 8K 鼠标 36A7 A883",
    "id": "p12f-feature-0x83-generic-36a7-a883"
  },
  "mchose-ax5-v2-cable": {
    "label": "迈从 MCHOSE AX5 V2 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-inverted-ff01",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4010",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE AX5 V2 鼠标（有线） 迈从 MCHOSE 3837 4010",
    "id": "mchose-ax5-v2-cable"
  },
  "mchose-a7x-ultra-cable": {
    "label": "迈从 MCHOSE A7X Ultra 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-inverted-ff01",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4011",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7X Ultra 鼠标（有线） 迈从 MCHOSE 3837 4011",
    "id": "mchose-a7x-ultra-cable"
  },
  "mchose-a7-v2-ultra-plus-cable": {
    "label": "迈从 MCHOSE A7 V2 Ultra+ 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-inverted-ff01",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4021",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7 V2 Ultra+ 鼠标（有线） 迈从 MCHOSE 3837 4021",
    "id": "mchose-a7-v2-ultra-plus-cable"
  },
  "mchose-a5-v2-ultra-cable": {
    "label": "迈从 MCHOSE A5 V2 Ultra 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-inverted-ff01",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "1102",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A5 V2 Ultra 鼠标（有线） 迈从 MCHOSE 41E4 1102",
    "id": "mchose-a5-v2-ultra-cable"
  },
  "jabra-evolve2-65-flex": {
    "label": "捷波朗 Jabra Evolve2 65 Flex 耳机",
    "vendor": "捷波朗 Jabra",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jabra-gnp-headset",
    "known_ids": [
      {
        "vid": "0B0E",
        "pid": "2517",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "捷波朗 Jabra Evolve2 65 Flex 耳机 0B0E 2517",
    "id": "jabra-evolve2-65-flex"
  },
  "jabra-evolve2-65-flex-usb": {
    "label": "捷波朗 Jabra Evolve2 65 Flex 耳机（USB 直连）",
    "vendor": "捷波朗 Jabra",
    "icon": "headset",
    "link": "USB",
    "profile": "jabra-gnp-headset",
    "known_ids": [
      {
        "vid": "0B0E",
        "pid": "2519",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "捷波朗 Jabra Evolve2 65 Flex 耳机 USB 直连 0B0E 2519",
    "id": "jabra-evolve2-65-flex-usb"
  },
  "jabra-evolve3-75": {
    "label": "捷波朗 Jabra Evolve3 75 耳机",
    "vendor": "捷波朗 Jabra",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jabra-gnp-headset",
    "known_ids": [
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
    "products": [],
    "keywords": "捷波朗 Jabra Evolve3 75 耳机 0B0E 2546 2548",
    "id": "jabra-evolve3-75"
  },
  "valkyrie-vk-m5-evo": {
    "label": "瓦尔基里 Valkyrie VK M5 EVO 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rongyuan-mouse",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A334",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie VK M5 EVO 鼠标 瓦尔基里 Valkyrie 374A A334",
    "id": "valkyrie-vk-m5-evo"
  },
  "motospeed-l7-mix-8k": {
    "label": "机械师 MACHENIKE L7 Mix 8K 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "motospeed-realtek",
    "known_ids": [
      {
        "vid": "0BDA",
        "pid": "FFE6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE L7 Mix 8K 鼠标 机械师 MACHENIKE 0BDA FFE6",
    "id": "motospeed-l7-mix-8k"
  },
  "motospeed-agm535r": {
    "label": "AGM535R 鼠标",
    "vendor": "AGM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "motospeed-realtek",
    "known_ids": [
      {
        "vid": "0BDA",
        "pid": "FFE7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AGM535R 鼠标 AGM 0BDA FFE7",
    "id": "motospeed-agm535r"
  },
  "motospeed-x6": {
    "label": "Motospeed X6 鼠标",
    "vendor": "Motospeed",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "motospeed-realtek",
    "known_ids": [
      {
        "vid": "0BDA",
        "pid": "FFF2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Motospeed X6 鼠标 Motospeed 0BDA FFF2",
    "id": "motospeed-x6"
  },
  "p12g-pulsar-fusion2-484d-1002": {
    "label": "派世 Pulsar 鼠标接收器（484D:1002）",
    "vendor": "派世 Pulsar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pulsar-fusion2",
    "known_ids": [
      {
        "vid": "484D",
        "pid": "1002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "派世 Pulsar 鼠标接收器（484D:1002） 484D 1002",
    "id": "p12g-pulsar-fusion2-484d-1002"
  },
  "p12g-atk-vxe-nordic54-373b-124c": {
    "label": "威界 VXE R1 NK 鼠标（有线）",
    "vendor": "威界 VXE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-vxe-nordic54",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "124C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "威界 VXE R1 NK 鼠标（有线） 威界 VXE 373B 124C",
    "id": "p12g-atk-vxe-nordic54-373b-124c"
  },
  "p12g-rongyuan-keyboard-374a-a281": {
    "label": "瓦尔基里 Valkyrie VK 99 Max V2 键盘",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A281",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "瓦尔基里 Valkyrie VK 99 Max V2 键盘 瓦尔基里 Valkyrie 374A A281",
    "id": "p12g-rongyuan-keyboard-374a-a281"
  },
  "p12g-gamesir-report12-f2-3537-1022": {
    "label": "盖世小鸡 GameSir G7 Pro 手柄（3537:1022 接收器）",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-report12-f2",
    "known_ids": [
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
    "products": [],
    "keywords": "盖世小鸡 GameSir G7 Pro 手柄（3537:1022 接收器） 3537 1022 6700",
    "id": "p12g-gamesir-report12-f2-3537-1022"
  },
  "p12g-mchose-a7-v3-3837-4028": {
    "label": "迈从 MCHOSE K7 V2 Ultra+ 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4028",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE K7 V2 Ultra+ 鼠标（有线） 迈从 MCHOSE 3837 4028",
    "id": "p12g-mchose-a7-v3-3837-4028"
  },
  "p12g-mchose-a7-v3-3837-4031": {
    "label": "迈从 MCHOSE A7 V3 Pro 鼠标（有线）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "4031",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7 V3 Pro 鼠标（有线） 迈从 MCHOSE 3837 4031",
    "id": "p12g-mchose-a7-v3-3837-4031"
  },
  "p12h-mchose-gmouse-a8a4-2255": {
    "label": "黑爵 AJAZZ AJ139 V2 MC 鼠标（有线）",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "yjx-mouse-f0",
    "known_ids": [
      {
        "vid": "A8A4",
        "pid": "2255",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ139 V2 MC 鼠标（有线） A8A4 2255",
    "id": "p12h-mchose-gmouse-a8a4-2255"
  },
  "p12h-ajazz-5c2f-248a-5c2e": {
    "label": "黑爵 AJAZZ AJ179 / AJ179 V2 鼠标（有线）",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-5c2f",
    "known_ids": [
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
    "products": [],
    "keywords": "黑爵 AJAZZ AJ179 AJ179 V2 鼠标（有线） 248A 5C2E 5D2E 5E2E",
    "id": "p12h-ajazz-5c2f-248a-5c2e"
  },
  "asus-rog-azoth-extreme": {
    "label": "华硕 ROG Azoth Extreme 夜魔 Extreme 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth Extreme 夜魔 Extreme 键盘 0B05 1B42 1B3F 0B05 1ACE",
    "id": "asus-rog-azoth-extreme"
  },
  "asus-rog-azoth-extreme-se": {
    "label": "华硕 ROG Azoth Extreme SE 夜魔 Extreme SE 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth Extreme SE 夜魔 Extreme SE 键盘 0B05 1CF1 1CEF 0B05 1ACE",
    "id": "asus-rog-azoth-extreme-se"
  },
  "asus-rog-azoth-x": {
    "label": "华硕 ROG Azoth X 夜魔 X 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth X 夜魔 X 键盘 0B05 1C25 1C24 0B05 1ACE",
    "id": "asus-rog-azoth-x"
  },
  "asus-rog-falchion": {
    "label": "华硕 ROG Falchion 魔导士 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard-falchion",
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
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Falchion 魔导士 键盘 0B05 193E 193C",
    "id": "asus-rog-falchion"
  },
  "asus-rog-falchion-rx-low-profile": {
    "label": "华硕 ROG Falchion RX Low Profile 魔导士 RX LP 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard-falchion",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1B06",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B04",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Falchion RX Low Profile 魔导士 RX LP 键盘 0B05 1B06 1B04 0B05 1ACE",
    "id": "asus-rog-falchion-rx-low-profile"
  },
  "asus-rog-strix-scope-ii-96": {
    "label": "华硕 ROG Strix Scope II 96 Wireless 游侠 2 96 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Scope II 96 Wireless 游侠 2 96 键盘 0B05 1AB0 1AAE 0B05 1ACE",
    "id": "asus-rog-strix-scope-ii-96"
  },
  "asus-rog-strix-scope-ii-96-rx": {
    "label": "华硕 ROG Strix Scope II 96 RX Wireless 游侠 2 96 RX 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Scope II 96 RX Wireless 游侠 2 96 RX 键盘 0B05 1B7A 1B78 0B05 1ACE",
    "id": "asus-rog-strix-scope-ii-96-rx"
  },
  "asus-rog-strix-scope-rx-tkl": {
    "label": "华硕 ROG Strix Scope RX TKL Wireless 游侠 RX TKL 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A07",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Scope RX TKL Wireless 游侠 RX TKL 键盘 0B05 1A07",
    "id": "asus-rog-strix-scope-rx-tkl"
  },
  "asus-rog-claymore-ii": {
    "label": "华硕 ROG Claymore II 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "196B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Claymore II 键盘 0B05 196B",
    "id": "asus-rog-claymore-ii"
  },
  "asus-rog-strix-scope-nx-wireless-deluxe": {
    "label": "华硕 ROG Strix Scope NX Wireless Deluxe 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "19F8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Scope NX Wireless Deluxe 键盘 0B05 19F8",
    "id": "asus-rog-strix-scope-nx-wireless-deluxe"
  },
  "asus-rog-azoth-extreme-edition-20": {
    "label": "华硕 ROG Azoth Extreme Edition 20 夜魔 Extreme Edition 20 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-keyboard",
    "known_ids": [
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
    "products": [],
    "keywords": "华硕 ROG Azoth Extreme Edition 20 夜魔 Extreme Edition 20 键盘 0B05 1DA4 1DA2 0B05 1ACE",
    "id": "asus-rog-azoth-extreme-edition-20"
  },
  "asus-rog-strix-morph-96-wireless": {
    "label": "华硕 ROG Strix Morph 96 Wireless 术士 98 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1CEA",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Morph 96 Wireless 术士 98 键盘 0B05 1CEA 0B05 1ACE",
    "id": "asus-rog-strix-morph-96-wireless"
  },
  "asus-rog-strix-morph-96-x-wireless": {
    "label": "华硕 ROG Strix Morph 96 X Wireless 术士 98 X 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1E0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Morph 96 X Wireless 术士 98 X 键盘 0B05 1E0C 0B05 1ACE",
    "id": "asus-rog-strix-morph-96-x-wireless"
  },
  "asus-rog-strix-morph-96-wireless-pbz": {
    "label": "华硕 ROG Strix Morph 96 Wireless PBZ 术士 98 影之刃零限定版 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1E5D",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Morph 96 Wireless PBZ 术士 98 影之刃零限定版 键盘 影之刃零 Phantom Blade Zero PBZ 限定版 0B05 1E5D 1ACE",
    "id": "asus-rog-strix-morph-96-wireless-pbz"
  },
  "asus-rog-azoth-ii": {
    "label": "华硕 ROG Azoth II 夜魔 II 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1DA0",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Azoth II 夜魔 II 键盘 0B05 1DA0 0B05 1ACE",
    "id": "asus-rog-azoth-ii"
  },
  "asus-rog-falcata": {
    "label": "华硕 ROG Falcata 影魔 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1C31",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Falcata 影魔 键盘 0B05 1C31 0B05 1ACE",
    "id": "asus-rog-falcata"
  },
  "asus-rog-falchion-ace-65-he-wireless": {
    "label": "华硕 ROG Falchion Ace 65 HE Wireless 魔导士 Ace 65 HE 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Falchion Ace 65 HE Wireless 魔导士 Ace 65 HE 键盘 0B05 1DF1 1E3D 1E3E 0B05 1ACE",
    "id": "asus-rog-falchion-ace-65-he-wireless"
  },
  "asus-rog-falchion-ace-tkl-he-wireless": {
    "label": "华硕 ROG Falchion Ace TKL HE Wireless 魔导士 Ace TKL HE 键盘",
    "vendor": "华硕 ROG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Falchion Ace TKL HE Wireless 魔导士 Ace TKL HE 键盘 0B05 1E05 1E41 1E42 0B05 1ACE",
    "id": "asus-rog-falchion-ace-tkl-he-wireless"
  },
  "asus-rog-tx75-analog": {
    "label": "华硕 ASUS 天选 TX75 Analog Gaming Keyboard 键盘",
    "vendor": "华硕 ASUS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "asus-rog-omni-kbd",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1D6A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ASUS 天选 TX75 Analog Gaming Keyboard 键盘 TX75 天选 模拟键盘 0B05 1D6A 1ACE",
    "id": "asus-rog-tx75-analog"
  },
  "rog-gladius-iii-aimpoint": {
    "label": "华硕 ROG Gladius III Aimpoint 战刃 3 AimPoint 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Gladius III Aimpoint 战刃 3 AimPoint 无线鼠标 0B05 1A72 1A70 0B05 1ACE",
    "id": "rog-gladius-iii-aimpoint"
  },
  "rog-gladius-iii-aimpoint-eva02": {
    "label": "华硕 ROG Gladius III Aimpoint EVA-02 战刃 3 EVA-02 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1B0C",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1B0A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Gladius III Aimpoint EVA-02 战刃 3 EVA-02 鼠标 0B05 1B0C 1B0A",
    "id": "rog-gladius-iii-aimpoint-eva02"
  },
  "rog-harpe-ace-aim-lab": {
    "label": "华硕 ROG Harpe Ace Aim Lab Edition 龙鳞 ACE Aim Lab 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Harpe Ace Aim Lab Edition 龙鳞 ACE 鼠标 0B05 1A94 1A92 0B05 1ACE",
    "id": "rog-harpe-ace-aim-lab"
  },
  "rog-keris-wireless-aimpoint": {
    "label": "华硕 ROG Keris Wireless Aimpoint 刃 无线 AimPoint 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris Wireless Aimpoint 刃 无线 AimPoint 鼠标 0B05 1A68 1A6A 1A66 0B05 1ACE",
    "id": "rog-keris-wireless-aimpoint"
  },
  "rog-keris-ii-ace": {
    "label": "华硕 ROG Keris II Ace 刃 II Ace 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris II Ace 刃 II Ace 鼠标 0B05 1B1A 1B18 1B16 0B05 1ACE",
    "id": "rog-keris-ii-ace"
  },
  "rog-keris-ii-origin": {
    "label": "华硕 ROG Keris II Origin 刃 II Origin 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris II Origin 刃 II Origin 鼠标 0B05 1C0E 1C0C 0B05 1ACE",
    "id": "rog-keris-ii-origin"
  },
  "rog-keris-ii-origin-kjp": {
    "label": "华硕 ROG Keris II Origin KJP 刃 II Origin 小岛工作室联名 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris II Origin KJP 刃 II Origin 小岛工作室联名 鼠标 Kojima Productions 小岛工作室 联名 KJP 0B05 1D4E 1D4C 1ACE",
    "id": "rog-keris-ii-origin-kjp"
  },
  "rog-harpe-ace-mini": {
    "label": "华硕 ROG Harpe Ace Mini 龙鳞 ACE Mini 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Harpe Ace Mini 龙鳞 ACE Mini 鼠标 0B05 1B65 1B63 0B05 1ACE",
    "id": "rog-harpe-ace-mini"
  },
  "rog-harpe-ace-extreme": {
    "label": "华硕 ROG Harpe Ace Extreme 龙鳞 ACE Extreme 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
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
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Harpe Ace Extreme 龙鳞 ACE Extreme 鼠标 0B05 1B68 1B69 1B67 0B05 1ACE",
    "id": "rog-harpe-ace-extreme"
  },
  "rog-strix-impact-iii-wireless": {
    "label": "华硕 ROG Strix Impact III Wireless 影刃 3 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-omni-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AD7",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1ACE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Impact III Wireless 影刃 3 无线鼠标 Impact III 影刃 3 无线 0B05 1AD7 1ACE",
    "id": "rog-strix-impact-iii-wireless"
  },
  "rog-harpe-ii-ace": {
    "label": "华硕 ROG Harpe II Ace 龙鳞 2 Ace 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-speednova",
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
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Harpe II Ace 龙鳞 2 Ace 鼠标 0B05 1AD0 1C69",
    "id": "rog-harpe-ii-ace"
  },
  "rog-harpe-ii-extreme": {
    "label": "华硕 ROG Harpe II Extreme 龙鳞 2 Extreme 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-speednova",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AD0",
        "wired_pid": ""
      }
    ],
    "products": [
      "extreme"
    ],
    "keywords": "华硕 ROG Harpe II Extreme 龙鳞 2 Extreme 鼠标 0B05 1AD0",
    "id": "rog-harpe-ii-extreme"
  },
  "rog-gladius-iii-wireless": {
    "label": "华硕 ROG Gladius III Wireless 战刃 3 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "197F",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "197D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Gladius III Wireless 战刃 3 无线鼠标 0B05 197F 197D",
    "id": "rog-gladius-iii-wireless"
  },
  "rog-chakram-x": {
    "label": "华硕 ROG Chakram X 魔刃 X 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A1A",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A18",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Chakram X 魔刃 X 无线鼠标 0B05 1A1A 1A18",
    "id": "rog-chakram-x"
  },
  "rog-spatha-x": {
    "label": "华硕 ROG Spatha X 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1979",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1977",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Spatha X 无线鼠标 0B05 1979 1977",
    "id": "rog-spatha-x"
  },
  "rog-tuf-gaming-m4-wireless": {
    "label": "华硕 TUF Gaming M4 Wireless 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "19F4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 TUF Gaming M4 Wireless 鼠标 华硕 ASUS TUF 电竞特工 M4 0B05 19F4",
    "id": "rog-tuf-gaming-m4-wireless"
  },
  "rog-tx-gaming-mouse": {
    "label": "华硕 天选 TX Gaming Mouse 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A8D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 天选 TX Gaming Mouse 鼠标 华硕 ASUS TX Gaming Mouse 天选 0B05 1A8D",
    "id": "rog-tx-gaming-mouse"
  },
  "rog-tx-gaming-mouse-mini": {
    "label": "华硕 天选 TX Gaming Mouse Mini 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AF5",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1AF3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 天选 TX Gaming Mouse Mini 鼠标 华硕 ASUS 天选 Mini 0B05 1AF5 1AF3",
    "id": "rog-tx-gaming-mouse-mini"
  },
  "rog-tx-gaming-mouse-mini-miku": {
    "label": "华硕 天选 TX Gaming Mouse Mini Miku Edition 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1C5A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 天选 TX Gaming Mouse Mini Miku Edition 鼠标 华硕 ASUS 天选 Mini Miku 初音未来 0B05 1C5A",
    "id": "rog-tx-gaming-mouse-mini-miku"
  },
  "rog-tuf-gaming-mini-miku": {
    "label": "华硕 TUF Gaming Mini Miku Edition 鼠标",
    "vendor": "华硕 ASUS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse",
    "known_ids": [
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
    "products": [],
    "keywords": "华硕 TUF Gaming Mini Miku Edition 鼠标 华硕 ASUS 初音未来 Miku 联名 0B05 1C57 1C56",
    "id": "rog-tuf-gaming-mini-miku"
  },
  "rog-chakram": {
    "label": "华硕 ROG Chakram 魔刃 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse-quarter",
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
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Chakram 魔刃 无线鼠标 0B05 18E5 18E3",
    "id": "rog-chakram"
  },
  "rog-keris-wireless": {
    "label": "华硕 ROG Keris Wireless 刃 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse-quarter",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1960",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "195E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris Wireless 刃 无线鼠标 0B05 1960 195E",
    "id": "rog-keris-wireless"
  },
  "rog-keris-wireless-eva": {
    "label": "华硕 ROG Keris Wireless EVA Edition 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse-quarter",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1A59",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1A57",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Keris Wireless EVA Edition 鼠标 0B05 1A59 1A57",
    "id": "rog-keris-wireless-eva"
  },
  "rog-pugio-ii": {
    "label": "华硕 ROG Pugio II 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse-quarter",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1908",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1906",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Pugio II 无线鼠标 0B05 1908 1906",
    "id": "rog-pugio-ii"
  },
  "rog-gladius-ii-wireless": {
    "label": "华硕 ROG Gladius II Wireless 战刃 2 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-mouse-quarter",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18A0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Gladius II Wireless 战刃 2 无线鼠标 0B05 18A0",
    "id": "rog-gladius-ii-wireless"
  },
  "rog-strix-carry": {
    "label": "华硕 ROG Strix Carry 无线鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-strix-carry",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18B4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Carry 无线鼠标 0B05 18B4",
    "id": "rog-strix-carry"
  },
  "asus-rog-pelta": {
    "label": "华硕 ROG Pelta 破风 无线耳机",
    "vendor": "华硕 ROG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "asus-rog-pelta",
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
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Pelta 破风 无线耳机 三模 破风 Pelta 无线耳机 0B05 1B84 1B82",
    "id": "asus-rog-pelta"
  },
  "asus-rog-delta-ii": {
    "label": "华硕 ROG Delta II 棱镜 2 无线耳机",
    "vendor": "华硕 ROG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "asus-rog-pelta",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1AFA",
        "wired_pid": ""
      },
      {
        "vid": "0B05",
        "pid": "1D41",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Delta II 棱镜 2 无线耳机 棱镜2 棱镜 II 无线耳机 三模 0B05 1AFA 1D41",
    "id": "asus-rog-delta-ii"
  },
  "asus-rog-delta-ii-pbz": {
    "label": "华硕 ROG Delta II 棱镜 2 影之刃零限定版 耳机",
    "vendor": "华硕 ROG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "asus-rog-pelta",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1E6B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Delta II 棱镜 2 影之刃零限定版 耳机 影之刃零 Phantom Blade Zero PBZ 联名 限定版 0B05 1E6B",
    "id": "asus-rog-delta-ii-pbz"
  },
  "rog-strix-go": {
    "label": "华硕 ROG Strix Go 2.4 风行 GO 耳机",
    "vendor": "华硕 ROG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "rog-strix-go",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "18D6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Go 2.4 风行 GO 耳机 风行GO 风行 GO 2.4G 无线耳机 0B05 18D6",
    "id": "rog-strix-go"
  },
  "rog-strix-go-electro-punk": {
    "label": "华硕 ROG Strix Go 2.4 风行 GO Electro Punk 耳机",
    "vendor": "华硕 ROG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "rog-strix-go",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "194F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "华硕 ROG Strix Go 2.4 风行 GO Electro Punk 耳机 风行GO Electro Punk 电音版 0B05 194F",
    "id": "rog-strix-go-electro-punk"
  },
  "atk-a87-pro": {
    "label": "艾泰克 ATK A87 Pro 键盘",
    "vendor": "艾泰克 ATK",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "atk-a87-pro",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "111F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "A87 PRO keyboard 键盘 ATK Pro 艾泰克 ATK A87 Pro 键盘",
    "id": "atk-a87-pro"
  },
  "lingbao-k98": {
    "label": "凌豹 LEOBOG K98 键盘",
    "vendor": "凌豹 LEOBOG",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "lingbao-k98",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "凌豹 LEOBOG K98 键盘 3554 FA09",
    "model_code": 530,
    "id": "lingbao-k98"
  },
  "aula-f99": {
    "label": "狼蛛 AULA F99 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f99",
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
    "products": [],
    "keywords": "AULA F99 Pro 狼蛛 F99 键盘 狼蛛 AULA F99 Pro 键盘",
    "model_code": 344,
    "id": "aula-f99"
  },
  "vgn-dragonfly3": {
    "label": "VGN 蜻蜓 Dragonfly3 SE 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-dragonfly3",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A01",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 Dragonfly3 SE 鼠标 VGN 蜻蜓 Dragonfly3 SE 鼠标",
    "id": "vgn-dragonfly3"
  },
  "atk-a9-air": {
    "label": "艾泰克 ATK A9 Air 大师+ 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-a9-air",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1278",
        "wired_pid": "1293"
      }
    ],
    "products": [],
    "keywords": "A9 Air 大师+ CompX ATK 艾泰克 鼠标 艾泰克 ATK A9 Air 大师+ 鼠标",
    "id": "atk-a9-air"
  },
  "imecoo-p1": {
    "label": "魅谷 IMECOO P1 鼠标",
    "vendor": "魅谷 IMECOO",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "imecoo-p1",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB34",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "IMECOO P1 魅谷 IMECOO P1 鼠标",
    "id": "imecoo-p1"
  },
  "x7-crociris": {
    "label": "CROCIRIS X7 8K 鼠标",
    "vendor": "CROCIRIS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "x7-crociris",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "AA20",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "X7 Receiver 8K CROCIRIS 鼠标 CROCIRIS X7 8K 鼠标",
    "id": "x7-crociris"
  },
  "hyperx-alpha2": {
    "label": "极度未知 HyperX Cloud Alpha 2 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-alpha2",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "08BE",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Alpha 2 极度未知 HyperX Cloud Alpha 2 耳机",
    "id": "hyperx-alpha2"
  },
  "moondrop-gm01": {
    "label": "水月雨 MOONDROP GM01 Pro 耳机",
    "vendor": "水月雨 MOONDROP",
    "icon": "headset",
    "link": "2.4G",
    "profile": "moondrop-gm01",
    "known_ids": [
      {
        "vid": "35D8",
        "pid": "0133",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "水月雨 GM01 Pro 水月雨 MOONDROP GM01 Pro 耳机",
    "id": "moondrop-gm01"
  },
  "hecate-g5m": {
    "label": "漫步者 HECATE G5M Pro 鼠标",
    "vendor": "漫步者 HECATE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hecate-g5m",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "D00B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "漫步者 HECATE G5M Pro 漫步者 HECATE G5M Pro 鼠标",
    "id": "hecate-g5m"
  },
  "ganss-gs3104": {
    "label": "高斯 GANSS GS3104T-Pro 键盘",
    "vendor": "高斯 GANSS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ganss-gs3104",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "gs3104t"
    ],
    "keywords": "高斯 GANSS GS3104T Pro 键盘 GS3104T-Pro 高斯 GANSS GS3104T-Pro 键盘",
    "id": "ganss-gs3104"
  },
  "darkrim-shadow": {
    "label": "寸渊影弑 DARKRIM SHADOW 耳机",
    "vendor": "寸渊影弑 DARKRIM",
    "icon": "headset",
    "link": "2.4G",
    "profile": "darkrim-shadow",
    "known_ids": [
      {
        "vid": "3654",
        "pid": "6901",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "影弑 DARKRIM 耳机 寸渊影弑 SHADOW 寸渊影弑 DARKRIM SHADOW 耳机",
    "id": "darkrim-shadow"
  },
  "lingbao-m5pro": {
    "label": "凌豹 LEOBOG M5PRO Max 鼠标",
    "vendor": "凌豹 LEOBOG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lingbao-m5pro",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "402D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "凌豹 LEOBOG M5PRO Max 鼠标 3151 402D",
    "id": "lingbao-m5pro"
  },
  "vgn-f1-moba-f503": {
    "label": "VGN 蜻蜓 F1 Moba 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-moba-f503",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F503",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 F1 Moba F503 Dragonfly 鼠标 VGN 蜻蜓 F1 Moba 鼠标",
    "id": "vgn-f1-moba-f503"
  },
  "vgn-f1-pro-f503": {
    "label": "VGN 蜻蜓 F1 Pro 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-moba-f503",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F503",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 F1 Pro F503 鼠标 VGN 蜻蜓 F1 Pro 鼠标",
    "id": "vgn-f1-pro-f503"
  },
  "vgn-f1-pro-max-f503": {
    "label": "VGN 蜻蜓 F1 Pro Max 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-f1-moba-f503",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F503",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN 蜻蜓 F1 Pro Max F503 鼠标 VGN 蜻蜓 F1 Pro Max 鼠标",
    "id": "vgn-f1-pro-max-f503"
  },
  "atk-v75x": {
    "label": "艾泰克 ATK V75X 有线键盘",
    "vendor": "艾泰克 ATK",
    "icon": "keyboard",
    "link": "USB",
    "profile": "atk-v75x",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5055",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ATK V75X Evision 键盘 有线 USB 艾泰克 ATK V75X 有线键盘",
    "id": "atk-v75x"
  },
  "zaopin-z2-mini": {
    "label": "Zaopin Z2 Mini 鼠标",
    "vendor": "Zaopin",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "zaopin-z2-mini",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F524",
        "wired_pid": "F526"
      }
    ],
    "products": [],
    "keywords": "Zaopin Z2 Mini 鼠标 Zaopin Z2 Mini 鼠标",
    "id": "zaopin-z2-mini"
  },
  "nzxt-lift-elite": {
    "label": "恩杰 NZXT Lift Elite 无线鼠标",
    "vendor": "恩杰 NZXT",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "nzxt-lift-elite",
    "known_ids": [
      {
        "vid": "1E71",
        "pid": "2101",
        "wired_pid": "2129"
      }
    ],
    "products": [],
    "keywords": "NZXT Lift Elite 鼠标 无线鼠标 恩杰 NZXT Lift Elite 无线鼠标",
    "id": "nzxt-lift-elite"
  },
  "zowie-ec-cw": {
    "label": "卓威 ZOWIE EC-CW 鼠标",
    "vendor": "卓威 ZOWIE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "zowie-ec-cw",
    "known_ids": [
      {
        "vid": "04A5",
        "pid": "8006",
        "wired_pid": "8005"
      }
    ],
    "products": [],
    "keywords": "ZOWIE EC1 EC2 EC3-CW 鼠标 EC-CW 卓威 ZOWIE EC-CW 鼠标",
    "id": "zowie-ec-cw"
  },
  "kysona-m600": {
    "label": "Kysona M600 鼠标",
    "vendor": "Kysona",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "kysona-m600",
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
    "products": [],
    "keywords": "Kysona M600 Mercury 鼠标 Kysona M600 鼠标",
    "id": "kysona-m600"
  },
  "mchose-l7-pro-passive": {
    "label": "迈从 MCHOSE L7 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-l7-pro-passive",
    "known_ids": [
      {
        "vid": "5253",
        "pid": "1020",
        "wired_pid": "00B0"
      }
    ],
    "products": [],
    "keywords": "MCHOSE L7 Pro 鼠标 迈从 迈从 MCHOSE L7 Pro 鼠标",
    "id": "mchose-l7-pro-passive"
  },
  "rapoo-vt3pro-passive": {
    "label": "雷柏 Rapoo VT3 Pro（旧协议）鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rapoo-vt3pro-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1215",
        "wired_pid": "4415"
      }
    ],
    "products": [],
    "keywords": "Rapoo 雷柏 VT3 Pro 鼠标 旧协议 雷柏 Rapoo VT3 Pro（旧协议）鼠标",
    "id": "rapoo-vt3pro-passive"
  },
  "dualshock4-usb-passive": {
    "label": "索尼 Sony DualShock 4 手柄（USB）",
    "vendor": "索尼 Sony",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "dualshock4-usb-passive",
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
    "products": [],
    "keywords": "Sony 索尼 DualShock 4 DS4 手柄 PS4 索尼 Sony DualShock 4 手柄（USB）",
    "id": "dualshock4-usb-passive"
  },
  "vgn-y2": {
    "label": "VGN Y2 鼠标",
    "vendor": "VGN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "vgn-y2",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB56",
        "wired_pid": "FB57"
      }
    ],
    "products": [],
    "keywords": "VGN Y2 鼠标 VGN Y2 鼠标",
    "id": "vgn-y2"
  },
  "epos-h3pro": {
    "label": "音珀 EPOS H3PRO Hybrid 耳机",
    "vendor": "EPOS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "epos-capricorn",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0303",
        "wired_pid": "0101"
      }
    ],
    "products": [
      "h3pro"
    ],
    "keywords": "EPOS 音珀 H3PRO Hybrid 耳机 1395 0303 0101",
    "id": "epos-h3pro"
  },
  "epos-gsp670": {
    "label": "音珀 EPOS GSP 670 耳机",
    "vendor": "EPOS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "epos-capricorn",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0089",
        "wired_pid": ""
      },
      {
        "vid": "1395",
        "pid": "0300",
        "wired_pid": "008A"
      }
    ],
    "products": [
      "gsp 670"
    ],
    "keywords": "EPOS 音珀 Sennheiser 森海塞尔 GSP 670 耳机 1395 0089 0300 008A",
    "id": "epos-gsp670"
  },
  "epos-gsa70s": {
    "label": "音珀 EPOS GSA 70S 耳机",
    "vendor": "EPOS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "epos-capricorn",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0301",
        "wired_pid": ""
      }
    ],
    "products": [
      "gsa 70s"
    ],
    "keywords": "EPOS 音珀 GSA 70S 耳机 1395 0301",
    "id": "epos-gsa70s"
  },
  "epos-gtw270": {
    "label": "音珀 EPOS GTW 270 Hybrid 耳机",
    "vendor": "EPOS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "epos-capricorn",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "009E",
        "wired_pid": ""
      }
    ],
    "products": [
      "gtw 270"
    ],
    "keywords": "EPOS 音珀 GTW 270 Hybrid 耳机 1395 009E",
    "id": "epos-gtw270"
  },
  "epos-h3-hybrid": {
    "label": "音珀 EPOS H3 Hybrid 耳机",
    "vendor": "EPOS",
    "icon": "headset",
    "link": "2.4G",
    "profile": "epos-capricorn",
    "known_ids": [
      {
        "vid": "1395",
        "pid": "0102",
        "wired_pid": ""
      }
    ],
    "products": [
      "h3 hybrid"
    ],
    "keywords": "EPOS 音珀 H3 Hybrid 耳机 1395 0102",
    "id": "epos-h3-hybrid"
  },
  "cherry-pixiu75": {
    "label": "樱桃 CHERRY PIXIU75 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-pixiu75",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "01E4",
        "wired_pid": "01E2"
      }
    ],
    "products": [],
    "keywords": "CHERRY 樱桃 PIXIU75 键盘 樱桃 CHERRY PIXIU75 键盘",
    "id": "cherry-pixiu75"
  },
  "rainy75-v2": {
    "label": "WOB Rainy75 V2 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rainy75-v2",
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
      }
    ],
    "products": [],
    "keywords": "WOB Rainy75 V2 键盘 WOB / PMO 36B0 3071 3075",
    "id": "rainy75-v2"
  },
  "wob-rainy98": {
    "label": "WOBKEY Rainy98 键盘",
    "vendor": "WOB / PMO",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rainy75-v2",
    "known_ids": [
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
    "products": [],
    "keywords": "WOBKEY Rainy98 键盘 WOB / PMO 36B0 3091 3098",
    "id": "wob-rainy98"
  },
  "wlmouse-gen1-4k": {
    "label": "万灵竞记 WLmouse Beast X 4K（Gen.1）鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "wlmouse-gen1-4k",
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
    "products": [],
    "keywords": "WLmouse 万灵 Beast X 4K Gen.1 A887 A888 36A7 鼠标 万灵竞记 WLmouse Beast X 4K（Gen.1）鼠标",
    "id": "wlmouse-gen1-4k"
  },
  "logitech-g735": {
    "label": "罗技 Logitech G735 耳机",
    "vendor": "罗技 Logitech",
    "icon": "headset",
    "link": "2.4G",
    "profile": "logitech-g735",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0AD8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Logitech 罗技 G735 Centurion 0AD8 耳机 罗技 Logitech G735 耳机",
    "id": "logitech-g735"
  },
  "logitech-g435-0adf": {
    "label": "罗技 Logitech G435 耳机（046D:0ADF）",
    "vendor": "罗技 Logitech",
    "icon": "headset",
    "link": "2.4G",
    "profile": "logitech-g435-0adf",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0ADF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Logitech 罗技 G435 LIGHTSPEED 0ADF 耳机 罗技 Logitech G435 耳机（046D:0ADF）",
    "id": "logitech-g435-0adf"
  },
  "logitech-pro-x2-lightspeed": {
    "label": "罗技 Logitech G PRO X 2 LIGHTSPEED 耳机",
    "vendor": "罗技 Logitech",
    "icon": "headset",
    "link": "2.4G",
    "profile": "logitech-pro-x2-lightspeed",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0AF7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Logitech 罗技 G PRO X 2 LIGHTSPEED 0AF7 Centurion FFA0 耳机 罗技 Logitech G PRO X 2 LIGHTSPEED 耳机",
    "id": "logitech-pro-x2-lightspeed"
  },
  "logitech-pro-x3-lightspeed": {
    "label": "罗技 Logitech G PRO X 3 LIGHTSPEED 耳机",
    "vendor": "罗技 Logitech",
    "icon": "headset",
    "link": "2.4G",
    "profile": "logitech-centurion",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B45",
        "wired_pid": ""
      }
    ],
    "products": [
      "g pro x 3"
    ],
    "keywords": "Logitech 罗技 G PRO X 3 LIGHTSPEED 0B45 Centurion FFA0 耳机",
    "id": "logitech-pro-x3-lightspeed"
  },
  "logitech-astro-a20-x": {
    "label": "罗技 Logitech ASTRO A20 X 耳机",
    "vendor": "罗技 Logitech",
    "icon": "headset",
    "link": "2.4G",
    "profile": "logitech-centurion",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B35",
        "wired_pid": "0B2E"
      }
    ],
    "products": [
      "a20 x"
    ],
    "keywords": "Logitech 罗技 ASTRO A20 X 0B35 0B2E Centurion FFA0 耳机",
    "id": "logitech-astro-a20-x"
  },
  "sony-inzone-h5": {
    "label": "索尼 Sony INZONE H5 耳机（054C:0EBF）",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-inzone-h5",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0EBF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "索尼 Sony INZONE H5 耳机（054C:0EBF） 054C 0EBF",
    "id": "sony-inzone-h5"
  },
  "sony-inzone-h9-ii": {
    "label": "索尼 Sony INZONE H9 II 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-inzone-h9-ii",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0FA8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 INZONE H9 II 耳机 索尼 Sony INZONE H9 II 耳机",
    "id": "sony-inzone-h9-ii"
  },
  "sony-pulse-explore": {
    "label": "索尼 Sony PULSE Explore 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-explore",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0ECC",
        "wired_pid": ""
      }
    ],
    "products": [
      "pulse explore"
    ],
    "keywords": "Sony 索尼 PULSE Explore 耳机 054C 0ECC PlayStation Link 2.4G",
    "id": "sony-pulse-explore"
  },
  "sony-pulse-explore-usb": {
    "label": "索尼 Sony PULSE Explore 耳机（USB 充电盒）",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "USB",
    "profile": "sony-pulse-explore",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0ED0",
        "wired_pid": ""
      }
    ],
    "products": [
      "pulse explore"
    ],
    "keywords": "Sony 索尼 PULSE Explore 耳机 USB 充电盒 054C 0ED0",
    "id": "sony-pulse-explore-usb"
  },
  "sony-inzone-buds": {
    "label": "索尼 Sony INZONE Buds 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-inzone-buds",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0EC2",
        "wired_pid": ""
      }
    ],
    "products": [
      "inzone buds"
    ],
    "keywords": "Sony 索尼 INZONE Buds 耳机 054C 0EC2 2.4G",
    "id": "sony-inzone-buds"
  },
  "eweadn-s9-089d": {
    "label": "前行者 EWEADN S9 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "eweadn-s9-089d",
    "known_ids": [
      {
        "vid": "089D",
        "pid": "062F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "EWEADN S9 鼠标 前行者 前行者 EWEADN S9 鼠标",
    "id": "eweadn-s9-089d"
  },
  "aula-l9": {
    "label": "狼蛛 AULA L9 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-l9",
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
      }
    ],
    "products": [],
    "keywords": "AULA L9 Ultra 鼠标 狼蛛 AULA L9 Ultra 鼠标 28FB 28FD",
    "id": "aula-l9"
  },
  "ajazz-ak870": {
    "label": "黑爵 AJAZZ AK870 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak870",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4011",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AJAZZ AK870 键盘 黑爵 黑爵 AJAZZ AK870 键盘",
    "id": "ajazz-ak870"
  },
  "rapoo-mt560-passive": {
    "label": "雷柏 Rapoo MT560 鼠标",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rapoo-mt560-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "1872",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Rapoo MT560 鼠标 雷柏 Rapoo MT560 鼠标",
    "id": "rapoo-mt560-passive"
  },
  "aula-g9-passive": {
    "label": "狼蛛 AULA G9 耳机",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "aula-g9-passive",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "0030",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AULA G9 耳机 狼蛛 AULA G9 耳机",
    "id": "aula-g9-passive"
  },
  "hyperx-cf2-passive": {
    "label": "极度未知 HyperX Cloud Flight 2 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cf2-passive",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0AC1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Flight 2 耳机 极度未知 HyperX Cloud Flight 2 耳机",
    "id": "hyperx-cf2-passive"
  },
  "akg-n9-hybrid": {
    "label": "AKG N9 Hybrid 耳机",
    "vendor": "AKG",
    "icon": "headset",
    "link": "2.4G",
    "profile": "akg-n9-hybrid",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "20D9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AKG N9 Hybrid 耳机 AKG N9 Hybrid 耳机",
    "id": "akg-n9-hybrid"
  },
  "mojhon-gale2": {
    "label": "墨将 MOJHON 烈风2 GALE2 手柄",
    "vendor": "墨将 MOJHON",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "mojhon-gale2",
    "known_ids": [
      {
        "vid": "E2B7",
        "pid": "122C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MOJHON 墨将 烈风2 GALE2 手柄 墨将 MOJHON 烈风2 GALE2 手柄",
    "id": "mojhon-gale2"
  },
  "flydigi-apex5": {
    "label": "飞智 Flydigi APEX5 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-apex5",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2501",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞智 Flydigi APEX5 手柄 APEX5 八爪鱼 5 37D7 2501",
    "id": "flydigi-apex5"
  },
  "pressplay-icarus": {
    "label": "Press Play ICARUS V2 Nearlink 鼠标",
    "vendor": "Press Play",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "pressplay-icarus",
    "known_ids": [
      {
        "vid": "7768",
        "pid": "6434",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Press Play ICARUS V2 Nearlink 7768:6434 鼠标 Press Play ICARUS V2 Nearlink 鼠标",
    "id": "pressplay-icarus"
  },
  "akko-s9-ultra": {
    "label": "艾酷 Akko Verge S9 Ultra 耳机",
    "vendor": "艾酷 Akko",
    "icon": "headset",
    "link": "2.4G",
    "profile": "akko-s9-ultra",
    "known_ids": [
      {
        "vid": "36EB",
        "pid": "1087",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Akko 艾酷 Verge S9 Ultra 36EB:1087 耳机 艾酷 Akko Verge S9 Ultra 耳机",
    "id": "akko-s9-ultra"
  },
  "hyperx-cloud-flight-16c4": {
    "label": "极度未知 HyperX Cloud Flight 耳机（旧接收器）",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-flight-16c4",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "16C4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Flight 16C4 极度未知 HyperX Cloud Flight 耳机（旧接收器）",
    "id": "hyperx-cloud-flight-16c4"
  },
  "hyperx-cloud-flight-1723": {
    "label": "极度未知 HyperX Cloud Flight 耳机（新接收器）",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-flight-1723",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "1723",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Flight 1723 极度未知 HyperX Cloud Flight 耳机（新接收器）",
    "id": "hyperx-cloud-flight-1723"
  },
  "hyperx-cloud-flight-1749": {
    "label": "极度未知 HyperX Cloud Flight PlayStation 版耳机（0951:1749）",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-flight-1749",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "1749",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "极度未知 HyperX Cloud Flight PlayStation 版耳机（0951:1749） 0951 1749",
    "id": "hyperx-cloud-flight-1749"
  },
  "hyperx-cloud-flight-0e90": {
    "label": "极度未知 HyperX Cloud Flight 耳机（HP 接收器）",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-flight-0e90",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0E90",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Flight HP 0E90 极度未知 HyperX Cloud Flight 耳机（HP 接收器）",
    "id": "hyperx-cloud-flight-0e90"
  },
  "hyperx-cloud-alpha-wireless": {
    "label": "极度未知 HyperX Cloud Alpha Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud-alpha-wireless",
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
    "products": [],
    "keywords": "HyperX Cloud Alpha Wireless 极度未知 HyperX Cloud Alpha Wireless 耳机",
    "id": "hyperx-cloud-alpha-wireless"
  },
  "cherry-mx2-pro": {
    "label": "樱桃 CHERRY MX 2.0S WL Pro 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-mx2-pro",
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
    "products": [],
    "keywords": "CHERRY MX 2.0S WL Pro 樱桃 CHERRY MX 2.0S WL Pro 键盘",
    "id": "cherry-mx2-pro"
  },
  "mchose-a7-compatible": {
    "label": "迈从 MCHOSE 旧 A7 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-compatible",
    "known_ids": [
      {
        "vid": "5253",
        "pid": "1021",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MCHOSE 迈从 A7 旧版 鼠标 迈从 MCHOSE 旧 A7 鼠标",
    "id": "mchose-a7-compatible"
  },
  "dareu-a950-air": {
    "label": "达尔优 DAREU A950 AIR V2 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-a950-air",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1175",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950 AIR V2 鼠标 260D 1175",
    "id": "dareu-a950-air"
  },
  "dareu-a950-wing": {
    "label": "达尔优 DAREU A950 Wing 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-a950-air",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1154",
        "wired_pid": "1196"
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950 Wing 鼠标 260D 1154 1196",
    "id": "dareu-a950-wing"
  },
  "dareu-a950-pro-mg": {
    "label": "达尔优 DAREU A950 PRO Mg 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-a950-air",
    "known_ids": [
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
    "products": [],
    "keywords": "达尔优 DAREU A950 PRO Mg 鼠标 260D 1114",
    "id": "dareu-a950-pro-mg"
  },
  "hyperx-cloud2-wireless": {
    "label": "极度未知 HyperX Cloud II Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud2-wireless",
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
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud II Wireless 飓风 2 无线耳机 03F0 0696 018B",
    "id": "hyperx-cloud2-wireless"
  },
  "hyperx-cloud-flight-playstation": {
    "label": "极度未知 HyperX Cloud Flight PlayStation 版耳机（03F0:0C8C）",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud2-wireless",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0C8C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "极度未知 HyperX Cloud Flight PlayStation 版耳机（03F0:0C8C） 03F0 0C8C",
    "id": "hyperx-cloud-flight-playstation"
  },
  "hyperx-cloud-stinger-2-wireless": {
    "label": "极度未知 HyperX Cloud Stinger 2 Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-cloud2-wireless",
    "known_ids": [
      {
        "vid": "03F0",
        "pid": "0D93",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Stinger 2 Wireless 耳机 03F0 0D93",
    "id": "hyperx-cloud-stinger-2-wireless"
  },
  "hyperx-cloud-stinger-core-wireless": {
    "label": "极度未知 HyperX Cloud Stinger Core Wireless 耳机",
    "vendor": "极度未知 HyperX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hyperx-stinger-core",
    "known_ids": [
      {
        "vid": "0951",
        "pid": "170B",
        "wired_pid": ""
      },
      {
        "vid": "0951",
        "pid": "1713",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0A93",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0B93",
        "wired_pid": ""
      },
      {
        "vid": "03F0",
        "pid": "0A8E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HyperX Cloud Stinger Core Wireless 耳机 0951 170B 1713 03F0 0A93 0B93 0A8E",
    "id": "hyperx-cloud-stinger-core-wireless"
  },
  "hitscan-hyperlight": {
    "label": "Hitscan Hyperlight 鼠标",
    "vendor": "Hitscan",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hitscan-hyperlight",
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
    "products": [],
    "keywords": "Hitscan Hyperlight 鼠标 3770 0200 0100",
    "id": "hitscan-hyperlight"
  },
  "hitscan-hyperlight-x": {
    "label": "Hitscan Hyperlight X 鼠标",
    "vendor": "Hitscan",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hitscan-hyperlight-x",
    "known_ids": [
      {
        "vid": "3770",
        "pid": "0136",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Hitscan Hyperlight X 鼠标 3770 0136",
    "id": "hitscan-hyperlight-x"
  },
  "hitscan-hyperlight-n": {
    "label": "Hitscan Hyperlight N 鼠标",
    "vendor": "Hitscan",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "hitscan-hyperlight-x",
    "known_ids": [
      {
        "vid": "3770",
        "pid": "0194",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Hitscan Hyperlight N 鼠标 3770 0194",
    "id": "hitscan-hyperlight-n"
  },
  "aula-f108": {
    "label": "狼蛛 AULA F108 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f108",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "f108"
    ],
    "keywords": "狼蛛 AULA F108 Pro 键盘 05AC 024F",
    "id": "aula-f108"
  },
  "aula-f75": {
    "label": "狼蛛 AULA F75 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f75-f87pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [
      "f75"
    ],
    "keywords": "狼蛛 AULA F75 键盘 3554 FA09",
    "id": "aula-f75"
  },
  "aula-f87-pro": {
    "label": "狼蛛 AULA F87 Pro 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f75-f87pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [
      "f87"
    ],
    "keywords": "狼蛛 AULA F87 Pro 键盘 3554 FA09",
    "id": "aula-f87-pro"
  },
  "rk-r87-pro": {
    "label": "Royal Kludge RK R87 Pro 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f75-f87pro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R87 Pro 键盘 RK87Pro RK R87 Pro",
    "model_code": 342,
    "id": "rk-r87-pro"
  },
  "aula-v3-se": {
    "label": "狼蛛 AULA V3 SE 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "kysona-m600",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V3 SE 鼠标 3554 F5D5",
    "id": "aula-v3-se"
  },
  "taidu-tsg808": {
    "label": "钛度 Taidu TSG808 鼠标",
    "vendor": "钛度 TAIDU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "kysona-m600",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "钛度 Taidu TSG808 鼠标 3554 F5D5",
    "id": "taidu-tsg808"
  },
  "redragon-m991": {
    "id": "redragon-m991",
    "label": "红龙 Redragon M991 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "kysona-m600",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "products": [
      "m991"
    ],
    "keywords": "红龙 Redragon M991 鼠标 红龙 Redragon"
  },
  "redragon-k1ng-max": {
    "id": "redragon-k1ng-max",
    "label": "红龙 Redragon K1NG Max 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "kysona-m600",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F5D5",
        "wired_pid": ""
      }
    ],
    "products": [
      "k1ng max"
    ],
    "keywords": "红龙 Redragon K1NG Max 鼠标 红龙 Redragon"
  },
  "delux-gh8k": {
    "label": "多彩 DELUX GH8K 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-gh8k",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB26",
        "wired_pid": ""
      }
    ],
    "products": [
      "gh8k"
    ],
    "keywords": "多彩 DELUX GH8K 鼠标 3554 FB26",
    "id": "delux-gh8k"
  },
  "delux-m900-ultra": {
    "label": "多彩 DELUX M900 Ultra 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "delux-gh8k",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FB26",
        "wired_pid": ""
      }
    ],
    "products": [
      "m900"
    ],
    "keywords": "多彩 DELUX M900 Ultra 鼠标 3554 FB26",
    "id": "delux-m900-ultra"
  },
  "mchose-g7-max": {
    "label": "迈从 MCHOSE G7 Max 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-g7-max",
    "known_ids": [
      {
        "vid": "41E4",
        "pid": "1001",
        "wired_pid": ""
      },
      {
        "vid": "41E4",
        "pid": "1003",
        "wired_pid": ""
      },
      {
        "vid": "41E4",
        "pid": "1204",
        "wired_pid": ""
      }
    ],
    "products": [
      "g7 max"
    ],
    "keywords": "迈从 MCHOSE G7 Max 鼠标 41E4 1001 1003 1204",
    "id": "mchose-g7-max"
  },
  "mchose-a5-pro": {
    "label": "迈从 MCHOSE A5 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a5-ax5-legacy",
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
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A5 Pro 鼠标 2023 F012 F013 F015 F016 F017",
    "id": "mchose-a5-pro"
  },
  "mchose-a5-pro-max": {
    "label": "迈从 MCHOSE A5 Pro Max 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a5-ax5-legacy",
    "known_ids": [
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
        "pid": "F018",
        "wired_pid": ""
      },
      {
        "vid": "2023",
        "pid": "F019",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A5 Pro Max 鼠标 2023 F013 F015 F018 F019",
    "id": "mchose-a5-pro-max"
  },
  "mchose-ax5-pro": {
    "label": "迈从 MCHOSE AX5 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a5-ax5-legacy",
    "known_ids": [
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
    "products": [],
    "keywords": "迈从 MCHOSE AX5 Pro 鼠标 2023 F023 F024 F025 F026",
    "id": "mchose-ax5-pro"
  },
  "mchose-ax5-pro-max": {
    "label": "迈从 MCHOSE AX5 Pro Max 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a5-ax5-legacy",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE AX5 Pro Max 鼠标 2023 F021 F022 F023 F024",
    "id": "mchose-ax5-pro-max"
  },
  "mchose-a7-v2-ultra": {
    "label": "迈从 MCHOSE A7 V2 Ultra 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v2-feature",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7 V2 Ultra 鼠标 3837 100B",
    "id": "mchose-a7-v2-ultra"
  },
  "mchose-a7-v2-pro": {
    "label": "迈从 MCHOSE A7 V2 Pro 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v2-feature",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7 V2 Pro 鼠标 3837 100B",
    "id": "mchose-a7-v2-pro"
  },
  "mchose-ax5-feature": {
    "label": "迈从 MCHOSE AX5 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v2-feature",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE AX5 鼠标 3837 100B",
    "id": "mchose-ax5-feature"
  },
  "mchose-l7-feature": {
    "label": "迈从 MCHOSE L7 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v2-feature",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE L7 鼠标 3837 100B",
    "id": "mchose-l7-feature"
  },
  "mchose-m7-feature": {
    "label": "迈从 MCHOSE M7 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v2-feature",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE M7 鼠标 3837 100B",
    "id": "mchose-m7-feature"
  },
  "mchose-a7-v2-ultra-input": {
    "label": "迈从 MCHOSE A7 V2 Ultra+ 鼠标（输入报告变体）",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7v2-input-passive",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "100B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7 V2 Ultra+ 鼠标 输入报告 3837 100B",
    "id": "mchose-a7-v2-ultra-input"
  },
  "mchose-a5-v3": {
    "label": "迈从 MCHOSE A5 V3 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1014",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "1018",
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
      }
    ],
    "products": [
      "a5 v3"
    ],
    "keywords": "迈从 MCHOSE A5 V3 鼠标 3837 1014 1018 4035 4042 4026 4034",
    "id": "mchose-a5-v3"
  },
  "mchose-k7-v2": {
    "label": "迈从 MCHOSE K7 V2 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-a7-v3",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1014",
        "wired_pid": ""
      },
      {
        "vid": "3837",
        "pid": "1018",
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
      },
      {
        "vid": "3837",
        "pid": "4028",
        "wired_pid": ""
      }
    ],
    "products": [
      "k7 v2"
    ],
    "keywords": "迈从 MCHOSE K7 V2 鼠标 3837 1014 1018 403B 4027 403C 4028",
    "id": "mchose-k7-v2"
  },
  "steelseries-arctis-7plus": {
    "label": "赛睿 SteelSeries Arctis 7+ 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-7plus",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "220E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7+ 耳机 220E",
    "id": "steelseries-arctis-7plus"
  },
  "steelseries-arctis-7plus-ps5": {
    "label": "赛睿 SteelSeries Arctis 7+ PS5 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-7plus",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2212",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7+ PS5 耳机 2212",
    "id": "steelseries-arctis-7plus-ps5"
  },
  "steelseries-arctis-7plus-xbox": {
    "label": "赛睿 SteelSeries Arctis 7+ Xbox 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-7plus",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2216",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7+ Xbox 耳机 2216",
    "id": "steelseries-arctis-7plus-xbox"
  },
  "steelseries-arctis-7plus-destiny": {
    "label": "赛睿 SteelSeries Arctis 7+ Destiny 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-7plus",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2236",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7+ Destiny 耳机 2236",
    "id": "steelseries-arctis-7plus-destiny"
  },
  "steelseries-arctis-nova5": {
    "label": "赛睿 SteelSeries Arctis Nova 5 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-nova5",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2232",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova 5 耳机 2232",
    "id": "steelseries-arctis-nova5"
  },
  "steelseries-arctis-nova5x": {
    "label": "赛睿 SteelSeries Arctis Nova 5X 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-nova5",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2253",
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
    "products": [],
    "keywords": "SteelSeries Arctis Nova 5X 耳机 2253 2255 2264",
    "id": "steelseries-arctis-nova5x"
  },
  "steelseries-nova3-wireless": {
    "label": "赛睿 SteelSeries Arctis Nova 3P Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-nova3-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2269",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova 3P Wireless 耳机 2269",
    "id": "steelseries-nova3-wireless"
  },
  "steelseries-arctis-nova3x": {
    "label": "赛睿 SteelSeries Arctis Nova 3X Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-nova3-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "226D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova 3X Wireless 耳机 226D",
    "id": "steelseries-arctis-nova3x"
  },
  "steelseries-arctis1": {
    "label": "赛睿 SteelSeries Arctis 1 Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis1",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12B3",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 1 Wireless 耳机 12B3",
    "id": "steelseries-arctis1"
  },
  "steelseries-arctis-1-wireless-xbox": {
    "label": "赛睿 SteelSeries Arctis 1 Wireless Xbox 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis1",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12B6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 1 Wireless Xbox 耳机 12B6",
    "id": "steelseries-arctis-1-wireless-xbox"
  },
  "steelseries-arctis-7x": {
    "label": "赛睿 SteelSeries Arctis 7X 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis1",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12D7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7X 耳机 12D7",
    "id": "steelseries-arctis-7x"
  },
  "steelseries-arctis-7p": {
    "label": "赛睿 SteelSeries Arctis 7P 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis1",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12D5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7P 耳机 12D5",
    "id": "steelseries-arctis-7p"
  },
  "steelseries-arctis-pro-wireless-2019": {
    "label": "赛睿 SteelSeries Arctis Pro Wireless 2019 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis7",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1252",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Pro Wireless 2019 耳机 1252",
    "id": "steelseries-arctis-pro-wireless-2019"
  },
  "steelseries-arctis7": {
    "label": "赛睿 SteelSeries Arctis 7 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis7",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1260",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 7 耳机 1260",
    "id": "steelseries-arctis7"
  },
  "steelseries-arctis-pro-gamedac": {
    "label": "赛睿 SteelSeries Arctis Pro GameDAC 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis7",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1280",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Pro GameDAC 耳机 1280",
    "id": "steelseries-arctis-pro-gamedac"
  },
  "steelseries-gamebuds": {
    "label": "赛睿 SteelSeries Arctis GameBuds 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-gamebuds",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "230A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis GameBuds 耳机 230A",
    "id": "steelseries-gamebuds"
  },
  "steelseries-gamebuds-x": {
    "label": "赛睿 SteelSeries Arctis GameBuds X 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-gamebuds",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2317",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis GameBuds X 耳机 1038 2317",
    "id": "steelseries-gamebuds-x"
  },
  "steelseries-arctis9": {
    "label": "赛睿 SteelSeries Arctis 9 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis9",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12C2",
        "wired_pid": ""
      },
      {
        "vid": "1038",
        "pid": "12C4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis 9 耳机 1038 12C2 12C4",
    "id": "steelseries-arctis9"
  },
  "steelseries-arctis-pro-wireless": {
    "label": "赛睿 SteelSeries Arctis Pro Wireless 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis-pro-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1290",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Pro Wireless 耳机 1038 1290",
    "id": "steelseries-arctis-pro-wireless"
  },
  "steelseries-nova-elite": {
    "label": "赛睿 SteelSeries Arctis Nova Elite 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-nova-elite",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2244",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova Elite 耳机 1038 2244",
    "id": "steelseries-nova-elite"
  },
  "steelseries-nova-pro-omni": {
    "label": "赛睿 SteelSeries Arctis Nova Pro Omni 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-nova-pro-omni",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "2290",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SteelSeries Arctis Nova Pro Omni 耳机 1038 2290",
    "id": "steelseries-nova-pro-omni"
  },
  "steelseries-aerox-wireless": {
    "label": "赛睿 SteelSeries Aerox 3 Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1838",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 3 Wireless 鼠标 1838",
    "id": "steelseries-aerox-wireless"
  },
  "steelseries-aerox-3-cs2-dragon-lore": {
    "label": "赛睿 SteelSeries Aerox 3 Wireless CS2 Dragon Lore 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1878",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 3 Wireless CS2 Dragon Lore 鼠标 1878",
    "id": "steelseries-aerox-3-cs2-dragon-lore"
  },
  "steelseries-aerox-5-wireless": {
    "label": "赛睿 SteelSeries Aerox 5 Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1852",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 5 Wireless 鼠标 1852",
    "id": "steelseries-aerox-5-wireless"
  },
  "steelseries-aerox-5-destiny-2": {
    "label": "赛睿 SteelSeries Aerox 5 Wireless Destiny 2 Edition 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "185C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 5 Wireless Destiny 2 Edition 鼠标 185C",
    "id": "steelseries-aerox-5-destiny-2"
  },
  "steelseries-aerox-5-diablo-4": {
    "label": "赛睿 SteelSeries Aerox 5 Wireless Diablo IV Edition 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1860",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 5 Wireless Diablo IV Edition 鼠标 1860",
    "id": "steelseries-aerox-5-diablo-4"
  },
  "steelseries-aerox-9-wireless": {
    "label": "赛睿 SteelSeries Aerox 9 Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1858",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 9 Wireless 鼠标 1858",
    "id": "steelseries-aerox-9-wireless"
  },
  "steelseries-aerox-9-wow": {
    "label": "赛睿 SteelSeries Aerox 9 Wireless WOW Edition 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1874",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Aerox 9 Wireless WOW Edition 鼠标 1874",
    "id": "steelseries-aerox-9-wow"
  },
  "steelseries-prime-wireless": {
    "label": "赛睿 SteelSeries Prime Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1840",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Prime Wireless 鼠标 1840",
    "id": "steelseries-prime-wireless"
  },
  "steelseries-prime-mini-wireless": {
    "label": "赛睿 SteelSeries Prime Mini Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1848",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Prime Mini Wireless 鼠标 1848",
    "id": "steelseries-prime-mini-wireless"
  },
  "glorious-model-o-wireless": {
    "label": "奥丁 Glorious Model O Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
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
      }
    ],
    "products": [],
    "keywords": "Glorious Model O Wireless 鼠标 258A:2022 258A:2011",
    "id": "glorious-model-o-wireless"
  },
  "glorious-model-d-wireless": {
    "label": "奥丁 Glorious Model D Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2023",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2012",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model D Wireless 鼠标 258A:2023 258A:2012",
    "id": "glorious-model-d-wireless"
  },
  "glorious-model-o-minus-wireless": {
    "label": "奥丁 Glorious Model O- Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2024",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2013",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O- Wireless 鼠标 258A:2024 258A:2013",
    "id": "glorious-model-o-minus-wireless"
  },
  "glorious-model-d-minus-wireless": {
    "label": "奥丁 Glorious Model D- Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2025",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2014",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model D- Wireless 鼠标 258A:2025 258A:2014",
    "id": "glorious-model-d-minus-wireless"
  },
  "glorious-model-o-pro-wireless": {
    "label": "奥丁 Glorious Model O PRO Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2027",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O PRO Wireless 鼠标 258A:2027",
    "id": "glorious-model-o-pro-wireless"
  },
  "glorious-series-one-pro-wireless": {
    "label": "奥丁 Glorious Series One PRO Wireless 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-wireless",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2031",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2018",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Series One PRO Wireless 鼠标 258A:2031 258A:2018",
    "id": "glorious-series-one-pro-wireless"
  },
  "glorious-model-o2-258a-wireless": {
    "label": "奥丁 Glorious Model O 2 Wireless 鼠标（258A:2033）",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-o2",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "2033",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O 2 Wireless 鼠标（258A:2033） 奥丁 Glorious 258A 2033",
    "id": "glorious-model-o2-258a-wireless"
  },
  "glorious-model-d2-pro-258a": {
    "label": "奥丁 Glorious Model D 2 PRO 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-o2",
    "known_ids": [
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
        "pid": "201C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model D 2 PRO 鼠标 258A:2034 258A:2036 258A:201A 258A:201C",
    "id": "glorious-model-d2-pro-258a"
  },
  "g-wolves-htm-plus": {
    "label": "游狼 G-Wolves HTM Plus 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3808",
        "wired_pid": "3817"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTM Plus 鼠标 33E4:3808/3817",
    "id": "g-wolves-htm-plus"
  },
  "g-wolves-hsk-pro-2": {
    "label": "游狼 G-Wolves HSK Pro 2.0 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "6808",
        "wired_pid": "6817"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Pro 2.0 鼠标 33E4:6808/6817",
    "id": "g-wolves-hsk-pro-2"
  },
  "g-wolves-htxu": {
    "label": "游狼 G-Wolves HTXU 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5608",
        "wired_pid": "5617"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTXU 鼠标 33E4:5608/5617",
    "id": "g-wolves-htxu"
  },
  "g-wolves-fenrir-pro": {
    "label": "游狼 G-Wolves Fenrir Pro 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3608",
        "wired_pid": "3617"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves Fenrir Pro 鼠标 33E4:3608/3617",
    "id": "g-wolves-fenrir-pro"
  },
  "g-wolves-lycan": {
    "label": "游狼 G-Wolves Lycan 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "4719",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves Lycan 鼠标 33E4:4719",
    "id": "g-wolves-lycan"
  },
  "g-wolves-warg-8k-new": {
    "label": "游狼 G-Wolves WARG 8K 鼠标（2.4G 接收器）",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-new",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3854",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves WARG 8K 鼠标（2.4G 接收器） 33E4:3854",
    "id": "g-wolves-warg-8k-new"
  },
  "g-wolves-vuk": {
    "label": "游狼 G-Wolves VUK 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3908",
        "wired_pid": "3917"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves VUK 鼠标 33E4:3908/3917",
    "id": "g-wolves-vuk"
  },
  "g-wolves-ht-s2": {
    "label": "游狼 G-Wolves HT-S2 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "7904",
        "wired_pid": "7913"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HT-S2 鼠标 33E4:7904/7913",
    "id": "g-wolves-ht-s2"
  },
  "g-wolves-fenrir-max": {
    "label": "游狼 G-Wolves Fenrir Max 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3708",
        "wired_pid": "3717"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves Fenrir Max 鼠标 33E4:3708/3717",
    "id": "g-wolves-fenrir-max"
  },
  "g-wolves-hts-ultra": {
    "label": "游狼 G-Wolves HTS Ultra 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5308",
        "wired_pid": "5317"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTS Ultra 鼠标 33E4:5308/5317",
    "id": "g-wolves-hts-ultra"
  },
  "g-wolves-htr": {
    "label": "游狼 G-Wolves HTR 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "7704",
        "wired_pid": "7713"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTR 鼠标 33E4:7704/7713",
    "id": "g-wolves-htr"
  },
  "g-wolves-fenrir": {
    "label": "游狼 G-Wolves Fenrir 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3508",
        "wired_pid": "3517"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves Fenrir 鼠标 33E4:3508/3517",
    "id": "g-wolves-fenrir"
  },
  "g-wolves-ht-s2-pro": {
    "label": "游狼 G-Wolves HT-S2 Pro 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "7908",
        "wired_pid": "7917"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HT-S2 Pro 鼠标 33E4:7908/7917",
    "id": "g-wolves-ht-s2-pro"
  },
  "g-wolves-hsk-pro": {
    "label": "游狼 G-Wolves HSK Pro 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5808",
        "wired_pid": "5817"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Pro 鼠标 33E4:5808/5817",
    "id": "g-wolves-hsk-pro"
  },
  "g-wolves-htx-mini": {
    "label": "游狼 G-Wolves HTX Mini 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "2708",
        "wired_pid": "2717"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTX Mini 鼠标 33E4:2708/2717",
    "id": "g-wolves-htx-mini"
  },
  "g-wolves-hts-plus": {
    "label": "游狼 G-Wolves HTS Plus 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5408",
        "wired_pid": "5417"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTS Plus 鼠标 33E4:5408/5417",
    "id": "g-wolves-hts-plus"
  },
  "g-wolves-htx": {
    "label": "游狼 G-Wolves HTX 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5708",
        "wired_pid": "5717"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTX 鼠标 33E4:5708/5717",
    "id": "g-wolves-htx"
  },
  "g-wolves-hsk-plus": {
    "label": "游狼 G-Wolves HSK Plus 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5908",
        "wired_pid": "5917"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Plus 鼠标 33E4:5908/5917",
    "id": "g-wolves-hsk-plus"
  },
  "g-wolves-hsk-lite": {
    "label": "游狼 G-Wolves HSK Lite 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "7204",
        "wired_pid": "7203"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Lite 鼠标 33E4:7204/7203",
    "id": "g-wolves-hsk-lite"
  },
  "g-wolves-htr-pro": {
    "label": "游狼 G-Wolves HTR Pro 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "7708",
        "wired_pid": "7717"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTR Pro 鼠标 33E4:7708/7717",
    "id": "g-wolves-htr-pro"
  },
  "g-wolves-hsk-pro-ace": {
    "label": "游狼 G-Wolves HSK Pro ACE 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5804",
        "wired_pid": "5803"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Pro ACE 鼠标 33E4:5804/5803",
    "id": "g-wolves-hsk-pro-ace"
  },
  "g-wolves-hts-plus-ace": {
    "label": "游狼 G-Wolves HTS Plus ACE 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5404",
        "wired_pid": "5403"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTS Plus ACE 鼠标 33E4:5404/5403",
    "id": "g-wolves-hts-plus-ace"
  },
  "g-wolves-htx-ace": {
    "label": "游狼 G-Wolves HTX ACE 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5704",
        "wired_pid": "5703"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HTX ACE 鼠标 33E4:5704/5703",
    "id": "g-wolves-htx-ace"
  },
  "g-wolves-hsk-plus-ace": {
    "label": "游狼 G-Wolves HSK Plus ACE 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "5904",
        "wired_pid": "5903"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HSK Plus ACE 鼠标 33E4:5904/5903",
    "id": "g-wolves-hsk-plus-ace"
  },
  "g-wolves-ht-s-ace": {
    "label": "游狼 G-Wolves HT-S ACE 鼠标",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "g-wolves-old",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "00AA",
        "wired_pid": "001A"
      }
    ],
    "products": [],
    "keywords": "游狼 G-Wolves HT-S ACE 鼠标 33E4:00AA/001A",
    "id": "g-wolves-ht-s-ace"
  },
  "flydigi-apex-6": {
    "label": "飞智 Flydigi APEX 6 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-new",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2502",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞智 Flydigi APEX 6 手柄 APEX 6 八爪鱼 6 37D7 2502",
    "id": "flydigi-apex-6"
  },
  "flydigi-apex6": {
    "label": "飞智 Flydigi 黑武士 5 Pro 手柄",
    "vendor": "飞智 Flydigi",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "flydigi-apex6",
    "known_ids": [
      {
        "vid": "37D7",
        "pid": "2401",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "飞智 Flydigi 黑武士 5 Pro Vader 手柄 37D7 2401",
    "id": "flydigi-apex6"
  },
  "keychron-m1": {
    "label": "渴创 Keychron M1 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D035",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M1 鼠标 3434:D035",
    "id": "keychron-m1"
  },
  "keychron-m2": {
    "label": "渴创 Keychron M2 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D03B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M2 鼠标 3434:D03B",
    "id": "keychron-m2"
  },
  "keychron-m2-mini": {
    "label": "渴创 Keychron M2 Mini 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D03D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M2 Mini 鼠标 3434:D03D",
    "id": "keychron-m2-mini"
  },
  "keychron-m3": {
    "label": "渴创 Keychron M3 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D032",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D033",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M3 鼠标 3434:D032 3434:D033",
    "id": "keychron-m3"
  },
  "keychron-m3-mini": {
    "label": "渴创 Keychron M3 Mini 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D036",
        "wired_pid": ""
      },
      {
        "vid": "3434",
        "pid": "D03E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M3 Mini 鼠标 3434:D036 3434:D03E",
    "id": "keychron-m3-mini"
  },
  "keychron-m6": {
    "label": "渴创 Keychron M6 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D03F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M6 鼠标 3434:D03F",
    "id": "keychron-m6"
  },
  "keychron-m7": {
    "label": "渴创 Keychron M7 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m-series",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D044",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M7 鼠标 3434:D044",
    "id": "keychron-m7"
  },
  "keychron-m4": {
    "label": "渴创 Keychron M4 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m4",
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
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M4 鼠标 3434:D043 3434:D053",
    "id": "keychron-m4"
  },
  "keychron-m5": {
    "label": "渴创 Keychron M5 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-m4",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D048",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M5 鼠标 3434:D048",
    "id": "keychron-m5"
  },
  "keychron-ultra-link-8k": {
    "label": "渴创 Keychron Ultra-Link 8K 鼠标接收器",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-8k-receiver",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D028",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron Ultra-Link 8K 鼠标接收器 3434:D028",
    "id": "keychron-ultra-link-8k"
  },
  "keychron-m3-4k": {
    "label": "渴创 Keychron M3 4K 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-8k-receiver",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D038",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M3 4K 鼠标 3434:D038",
    "id": "keychron-m3-4k"
  },
  "keychron-nape-pro": {
    "label": "渴创 Keychron Nape Pro 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D026",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron Nape Pro 鼠标 3434:D026",
    "id": "keychron-nape-pro"
  },
  "keychron-link-km-mouse": {
    "label": "渴创 Keychron Link-KM 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D029",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron Link-KM 鼠标 3434:D029",
    "id": "keychron-link-km-mouse"
  },
  "keychron-turbolink-8k": {
    "label": "渴创 Keychron TurboLink 8K 鼠标接收器",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D05A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron TurboLink 8K 鼠标接收器 3434:D05A",
    "id": "keychron-turbolink-8k"
  },
  "keychron-g6-he-8k": {
    "label": "渴创 Keychron G6 HE 8K 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D09D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron G6 HE 8K 鼠标 3434:D09D",
    "id": "keychron-g6-he-8k"
  },
  "keychron-bm25": {
    "label": "渴创 Keychron BM25 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D062",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron BM25 鼠标 3434:D062",
    "id": "keychron-bm25"
  },
  "candysign-link": {
    "label": "CANDYSIGN Link 鼠标接收器",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D024",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "CANDYSIGN Link 鼠标接收器 渴创 Keychron 3434 D024",
    "id": "candysign-link"
  },
  "keychron-receiver-b1-pro": {
    "label": "渴创 Keychron 无线接收器（B1 Pro）",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D027",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron 无线接收器（B1 Pro） 3434:D027",
    "id": "keychron-receiver-b1-pro"
  },
  "keychron-m6-8k": {
    "label": "渴创 Keychron M6 8K 鼠标",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D049",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron M6 8K 鼠标 3434:D049",
    "id": "keychron-m6-8k"
  },
  "keychron-ultra-link-8k-nordic": {
    "label": "渴创 Keychron Ultra-Link 8K 鼠标接收器（Nordic）",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D05B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron Ultra-Link 8K 鼠标接收器（Nordic） 3434:D05B",
    "id": "keychron-ultra-link-8k-nordic"
  },
  "jd-jz-m5-d107": {
    "label": "京东京造 JZ M5 无线鼠标接收器（D107）",
    "vendor": "京东京造",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D107",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "京东京造 JZ M5 无线鼠标接收器（D107） 362D D107",
    "id": "jd-jz-m5-d107"
  },
  "jd-jz-m5-d108": {
    "label": "京东京造 JZ M5 无线鼠标接收器（D108）",
    "vendor": "京东京造",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D108",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "京东京造 JZ M5 无线鼠标接收器（D108） 362D D108",
    "id": "jd-jz-m5-d108"
  },
  "keychron-k8-max": {
    "label": "渴创 Keychron K8 Max 键盘",
    "vendor": "渴创 Keychron",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-qmk",
    "known_ids": [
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
    "products": [],
    "keywords": "渴创 Keychron K8 Max 键盘 3434 0A80 0A81 0A82 0A83 0A84 0A85",
    "id": "keychron-k8-max"
  },
  "keychron-1k-link-receiver": {
    "label": "渴创 Keychron 1K Link 接收器（QMK 键盘）",
    "vendor": "渴创 Keychron",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-qmk",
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
      }
    ],
    "products": [],
    "keywords": "渴创 Keychron 1K Link 接收器 QMK 键盘 3434 D030 D031",
    "id": "keychron-1k-link-receiver"
  },
  "lemokey-1k-link-receiver": {
    "label": "Lemokey 1K Link 接收器（QMK 键盘）",
    "vendor": "Lemokey",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "keychron-qmk",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D030",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Lemokey 1K Link 接收器 QMK 键盘 362D D030",
    "id": "lemokey-1k-link-receiver"
  },
  "astro-a50-gen5": {
    "label": "ASTRO A50 Gen 5 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-a50-gen5",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B1C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ASTRO A50 Gen 5 耳机 046D 0B1C",
    "id": "astro-a50-gen5"
  },
  "astro-a50-x": {
    "label": "ASTRO A50 X 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-a50-gen5",
    "known_ids": [
      {
        "vid": "046D",
        "pid": "0B0B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ASTRO A50 X 耳机 046D 0B0B",
    "id": "astro-a50-x"
  },
  "astro-a50-gen4": {
    "label": "ASTRO A50 Gen 4 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-gen4",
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
      }
    ],
    "products": [],
    "keywords": "ASTRO A50 Gen 4 耳机 9886 002C 002D 002A",
    "id": "astro-a50-gen4"
  },
  "astro-a50-gen3": {
    "label": "ASTRO A50 Gen 3 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-gen4",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "ASTRO A50 Gen 3 耳机 9886 0015 0014 0018 001D 0026",
    "id": "astro-a50-gen3"
  },
  "astro-a20-wireless": {
    "label": "ASTRO A20 Wireless 耳机",
    "vendor": "ASTRO",
    "icon": "headset",
    "link": "2.4G",
    "profile": "astro-gen4",
    "known_ids": [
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
    "products": [],
    "keywords": "ASTRO A20 Wireless 耳机 9886 0037 0038 0039 0043 0044 0045",
    "id": "astro-a20-wireless"
  },
  "jbl-quantum-910": {
    "label": "JBL Quantum 910 Wireless 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-passive",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "2088",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "JBL Quantum 910 Wireless 耳机 0ECB 2088",
    "id": "jbl-quantum-910"
  },
  "jbl-quantum-tws": {
    "label": "JBL Quantum TWS 耳机",
    "vendor": "JBL",
    "icon": "earbuds",
    "link": "2.4G",
    "profile": "jbl-quantum-passive",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "208A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "JBL Quantum TWS 耳机 0ECB 208A",
    "id": "jbl-quantum-tws"
  },
  "jbl-quantum-350": {
    "label": "JBL Quantum 350 Wireless 耳机",
    "vendor": "JBL",
    "icon": "headset",
    "link": "2.4G",
    "profile": "jbl-quantum-350",
    "known_ids": [
      {
        "vid": "0ECB",
        "pid": "206B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "JBL Quantum 350 Wireless 耳机 0ECB 206B",
    "id": "jbl-quantum-350"
  },
  "sony-pulse-3d": {
    "label": "索尼 Sony PULSE 3D 无线耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0D5E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 PULSE 3D 无线耳机 054C 0D5E",
    "id": "sony-pulse-3d"
  },
  "sony-gold-wireless": {
    "label": "索尼 Sony Gold Wireless 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "12BA",
        "pid": "0035",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 Gold Wireless 无线耳机 12BA 0035",
    "id": "sony-gold-wireless"
  },
  "sony-platinum-wireless": {
    "label": "索尼 Sony Platinum Wireless 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "12BA",
        "pid": "0050",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 Platinum Wireless 无线耳机 12BA 0050",
    "id": "sony-platinum-wireless"
  },
  "sony-inzone-h9": {
    "id": "sony-inzone-h9",
    "label": "索尼 Sony INZONE H9 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0E4C",
        "wired_pid": ""
      }
    ],
    "products": [
      "inzone h9"
    ],
    "keywords": "索尼 Sony INZONE H9 耳机 索尼 Sony"
  },
  "sony-inzone-h7": {
    "id": "sony-inzone-h7",
    "label": "索尼 Sony INZONE H7 耳机",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0E4C",
        "wired_pid": ""
      }
    ],
    "products": [
      "inzone h7"
    ],
    "keywords": "索尼 Sony INZONE H7 耳机 索尼 Sony"
  },
  "sony-inzone-h5-0ec0": {
    "label": "索尼 Sony INZONE H5 耳机（054C:0EC0）",
    "vendor": "索尼 Sony",
    "icon": "headset",
    "link": "2.4G",
    "profile": "sony-pulse-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0EC0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "索尼 Sony INZONE H5 耳机（054C:0EC0） 054C 0EC0",
    "id": "sony-inzone-h5-0ec0"
  },
  "sony-dualsense": {
    "label": "索尼 Sony DualSense 手柄（USB）",
    "vendor": "索尼 Sony",
    "icon": "gamepad",
    "link": "USB",
    "profile": "dualsense-usb-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0CE6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 DualSense 手柄 USB 054C 0CE6",
    "id": "sony-dualsense"
  },
  "sony-dualsense-edge": {
    "label": "索尼 Sony DualSense Edge 手柄（USB）",
    "vendor": "索尼 Sony",
    "icon": "gamepad",
    "link": "USB",
    "profile": "dualsense-usb-passive",
    "known_ids": [
      {
        "vid": "054C",
        "pid": "0DF2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Sony 索尼 DualSense Edge 手柄 USB 054C 0DF2",
    "id": "sony-dualsense-edge"
  },
  "angry-miao-am-infinity-8k": {
    "label": "怒喵 Angry Miao AM Infinity 8K 鼠标",
    "vendor": "怒喵 Angry Miao",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "angry-miao-am-infinity",
    "known_ids": [
      {
        "vid": "0E8D",
        "pid": "0880",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "怒喵 Angry Miao AM Infinity 8K 鼠标 0E8D 0880",
    "id": "angry-miao-am-infinity-8k"
  },
  "angry-miao-am-infinity-97": {
    "label": "怒喵 Angry Miao AM Infinity .97 鼠标",
    "vendor": "怒喵 Angry Miao",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "angry-miao-am-infinity",
    "known_ids": [
      {
        "vid": "0E8D",
        "pid": "0703",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "怒喵 Angry Miao AM Infinity .97 鼠标 0E8D 0703",
    "id": "angry-miao-am-infinity-97"
  },
  "lofree-flow-lite84": {
    "label": "洛斐 Lofree Flow Lite84 键盘",
    "vendor": "洛斐 Lofree",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "lofree-flow",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      },
      {
        "vid": "3554",
        "pid": "FA0A",
        "wired_pid": ""
      }
    ],
    "products": [
      "flow",
      "lite84"
    ],
    "keywords": "洛斐 Lofree Flow Lite84 键盘 05AC 024F 3554 FA0A",
    "id": "lofree-flow-lite84"
  },
  "lofree-hyzen": {
    "label": "洛斐 Lofree Hyzen 键盘",
    "vendor": "洛斐 Lofree",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "lofree-flow",
    "known_ids": [
      {
        "vid": "388D",
        "pid": "0025",
        "wired_pid": ""
      }
    ],
    "products": [
      "hyzen"
    ],
    "keywords": "洛斐 Lofree Hyzen 键盘 388D 0025",
    "id": "lofree-hyzen"
  },
  "jd-keychron-link-km": {
    "label": "京东京造无线鼠标（Keychron Link-KM 代工）",
    "vendor": "京东京造",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "jd-keychron-link-km",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D107",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "京东京造 JZ M5 无线鼠标 Keychron Link-KM 362D D107",
    "id": "jd-keychron-link-km"
  },
  "beitop-kp40a": {
    "id": "beitop-kp40a",
    "label": "北通 BETOP KP40A（鲲鹏 40）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitong-kp40a",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5146",
        "wired_pid": "5145"
      }
    ],
    "products": [
      "kp40a"
    ],
    "keywords": "北通 BETOP KP40A（鲲鹏 40）手柄 北通 BETOP"
  },
  "beitop-kp40b": {
    "id": "beitop-kp40b",
    "label": "北通 BETOP KP40B（鲲鹏 40）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitong-kp40a",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5146",
        "wired_pid": "5145"
      }
    ],
    "products": [
      "kp40b"
    ],
    "keywords": "北通 BETOP KP40B（鲲鹏 40）手柄 北通 BETOP"
  },
  "beitop-kp40mck": {
    "id": "beitop-kp40mck",
    "label": "北通 BETOP KP40MCK 鸣潮联名款手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5164",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp40mck"
    ],
    "keywords": "北通 BETOP KP40MCK 鸣潮联名款手柄 北通 BETOP"
  },
  "beitop-kp40mcf": {
    "id": "beitop-kp40mcf",
    "label": "北通 BETOP KP40MCF 鸣潮联名款手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5166",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp40mcf"
    ],
    "keywords": "北通 BETOP KP40MCF 鸣潮联名款手柄 北通 BETOP"
  },
  "beitop-kp70a": {
    "id": "beitop-kp70a",
    "label": "北通 BETOP KP70A（鲲鹏 70 AI 旗舰）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5130",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70a"
    ],
    "keywords": "北通 BETOP KP70A（鲲鹏 70 AI 旗舰）手柄 北通 BETOP"
  },
  "beitop-kp70c": {
    "id": "beitop-kp70c",
    "label": "北通 BETOP KP70C（鲲鹏 70 6D 升级款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5174",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70c"
    ],
    "keywords": "北通 BETOP KP70C（鲲鹏 70 6D 升级款）手柄 北通 BETOP"
  },
  "beitop-kp20d": {
    "id": "beitop-kp20d",
    "label": "北通 BETOP KP20D（鲲鹏 20 绝尘白）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5159",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp20d"
    ],
    "keywords": "北通 BETOP KP20D（鲲鹏 20 绝尘白）手柄 北通 BETOP"
  },
  "beitop-kp20dl": {
    "id": "beitop-kp20dl",
    "label": "北通 BETOP KP20DL（战双帕弥什联名款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5170",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp20dl"
    ],
    "keywords": "北通 BETOP KP20DL（战双帕弥什联名款）手柄 北通 BETOP"
  },
  "beitop-kp50b": {
    "id": "beitop-kp50b",
    "label": "北通 BETOP KP50B（鲲鹏 50 云翼白）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5134",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp50b"
    ],
    "keywords": "北通 BETOP KP50B（鲲鹏 50 云翼白）手柄 北通 BETOP"
  },
  "beitop-kp50c": {
    "id": "beitop-kp50c",
    "label": "北通 BETOP KP50C（鲲鹏 50 星穹紫）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "514A",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp50c"
    ],
    "keywords": "北通 BETOP KP50C（鲲鹏 50 星穹紫）手柄 北通 BETOP"
  },
  "beitop-kp50d": {
    "id": "beitop-kp50d",
    "label": "北通 BETOP KP50D（解限机联名款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5151",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp50d"
    ],
    "keywords": "北通 BETOP KP50D（解限机联名款）手柄 北通 BETOP"
  },
  "beitop-kp50e": {
    "id": "beitop-kp50e",
    "label": "北通 BETOP KP50E（解限机联名款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5153",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp50e"
    ],
    "keywords": "北通 BETOP KP50E（解限机联名款）手柄 北通 BETOP"
  },
  "beitop-kp70a1": {
    "id": "beitop-kp70a1",
    "label": "北通 BETOP KP70A1（鲲鹏 70 午马限定款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "516E",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70a1"
    ],
    "keywords": "北通 BETOP KP70A1（鲲鹏 70 午马限定款）手柄 北通 BETOP"
  },
  "beitop-kp70b": {
    "id": "beitop-kp70b",
    "label": "北通 BETOP KP70B（鲲鹏 70 AI 智控旗舰）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5160",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70b"
    ],
    "keywords": "北通 BETOP KP70B（鲲鹏 70 AI 智控旗舰）手柄 北通 BETOP"
  },
  "beitop-kp70c1": {
    "id": "beitop-kp70c1",
    "label": "北通 BETOP KP70C1（鲲鹏 70 异环联名款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "518B",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70c1"
    ],
    "keywords": "北通 BETOP KP70C1（鲲鹏 70 异环联名款）手柄 北通 BETOP"
  },
  "beitop-kp70c2": {
    "id": "beitop-kp70c2",
    "label": "北通 BETOP KP70C2（鲲鹏 70 异环联名款）手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitop-kp-series",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "518D",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp70c2"
    ],
    "keywords": "北通 BETOP KP70C2（鲲鹏 70 异环联名款）手柄 北通 BETOP"
  },
  "darmoshark-m3": {
    "label": "达摩鲨 Darmoshark M3 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "darmoshark-telink",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF30",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3 鼠标 248A FF30",
    "id": "darmoshark-m3"
  },
  "darmoshark-m3s": {
    "label": "达摩鲨 Darmoshark M3S 鼠标",
    "vendor": "达摩鲨 Darmoshark",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "darmoshark-telink",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF31",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达摩鲨 Darmoshark M3S 鼠标 248A FF31",
    "id": "darmoshark-m3s"
  },
  "acer-omr404": {
    "label": "宏碁 Acer OMR404 鼠标",
    "vendor": "宏碁 Acer",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "darmoshark-telink",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF41",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "宏碁 Acer OMR404 鼠标 248A FF41",
    "id": "acer-omr404"
  },
  "ardor-gaming-fury-plus": {
    "label": "ARDOR GAMING Fury Plus 鼠标",
    "vendor": "ARDOR GAMING",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "darmoshark-telink",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF43",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ARDOR GAMING Fury Plus 鼠标 248A FF43",
    "id": "ardor-gaming-fury-plus"
  },
  "rakk-kaptan": {
    "label": "RAKK Kaptan 鼠标",
    "vendor": "RAKK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "darmoshark-telink",
    "known_ids": [
      {
        "vid": "248A",
        "pid": "FF4B",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "RAKK Kaptan 鼠标 248A FF4B",
    "id": "rakk-kaptan"
  },
  "gamesir-nova-2": {
    "label": "盖世小鸡 GameSir Nova 2 / 启明星 2 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-nova",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1098",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "100F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "盖世小鸡 GameSir Nova 2 启明星 2 手柄 3537 1098 100F",
    "id": "gamesir-nova-2"
  },
  "gamesir-nova-2-lite": {
    "label": "盖世小鸡 GameSir Nova 2 Lite 手柄",
    "vendor": "盖世小鸡 GameSir",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "gamesir-nova",
    "known_ids": [
      {
        "vid": "3537",
        "pid": "1098",
        "wired_pid": ""
      },
      {
        "vid": "3537",
        "pid": "100F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "盖世小鸡 GameSir Nova 2 Lite 手柄 3537 1098 100F",
    "id": "gamesir-nova-2-lite"
  },
  "nuphy-wh80": {
    "label": "NuPhy WH80 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "A011",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "8F01",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "6139",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "NuPhy WH80 键盘 19F5 A011 8F01 6139",
    "id": "nuphy-wh80"
  },
  "nuphy-node-100-lp": {
    "label": "NuPhy Node 100 LP 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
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
      }
    ],
    "products": [
      "node 100"
    ],
    "keywords": "NuPhy Node 100 LP / Node 100 键盘 19F5 1036 1037 1038 103A 103B 103C 2620",
    "id": "nuphy-node-100-lp"
  },
  "nuphy-air65-v3": {
    "label": "NuPhy Air65 V3 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "2620",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "102B",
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
      }
    ],
    "products": [
      "air65 v3"
    ],
    "keywords": "NuPhy Air65 V3 键盘 19F5 2620 102B 1040 1042 不支持电量",
    "id": "nuphy-air65-v3"
  },
  "rk-t98-wireless": {
    "label": "Royal Kludge RK T98 2.4G 键盘",
    "vendor": "Royal Kludge / Bytech",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "8F0B",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "A023",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK T98 G-COME 键盘 19F5 8F0B A023",
    "id": "rk-t98-wireless"
  },
  "nuphy-evo75s": {
    "label": "NuPhy EVO75s 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "8F17",
        "wired_pid": ""
      }
    ],
    "products": [
      "evo75s"
    ],
    "keywords": "NuPhy EVO75s 2.4G 键盘 19F5 8F17",
    "id": "nuphy-evo75s"
  },
  "finalmouse-ultralightx": {
    "label": "Finalmouse UltralightX 鼠标",
    "vendor": "Finalmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "finalmouse-xpanel",
    "known_ids": [
      {
        "vid": "361D",
        "pid": "0100",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Finalmouse UltralightX 鼠标 361D 0100",
    "id": "finalmouse-ultralightx"
  },
  "finalmouse-starlight-x": {
    "label": "Finalmouse Starlight X 鼠标",
    "vendor": "Finalmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "finalmouse-xpanel",
    "known_ids": [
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
    "products": [],
    "keywords": "Finalmouse Starlight X 鼠标 361D 0300 0301",
    "id": "finalmouse-starlight-x"
  },
  "bloody-3065": {
    "label": "血手幽灵 Bloody R72 Ultra 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3065",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Ultra 血手幽灵 Bloody 鼠标 1956 3065",
    "id": "bloody-3065"
  },
  "bloody-3066": {
    "label": "血手幽灵 Bloody R72 Pro 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3066",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Pro 血手幽灵 Bloody 鼠标 1956 3066",
    "id": "bloody-3066"
  },
  "bloody-3067": {
    "label": "血手幽灵 Bloody R73 Ultra 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3067",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Ultra 血手幽灵 Bloody 鼠标 1956 3067",
    "id": "bloody-3067"
  },
  "bloody-3068": {
    "label": "血手幽灵 Bloody R73 Pro 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3068",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Pro 血手幽灵 Bloody 鼠标 1956 3068",
    "id": "bloody-3068"
  },
  "bloody-3046": {
    "label": "血手幽灵 Bloody R72 Ultra Duo 鼠标（3046）",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3046",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "血手幽灵 Bloody R72 Ultra Duo 鼠标（3046） 1956 3046 3031 3064 3088 2088",
    "id": "bloody-3046"
  },
  "bloody-3047": {
    "label": "血手幽灵 Bloody R72 Pro Duo 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3047",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Pro Duo 血手幽灵 Bloody 鼠标 1956 3047",
    "id": "bloody-3047"
  },
  "bloody-3050": {
    "label": "血手幽灵 Bloody R73 Ultra Duo 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3050",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Ultra Duo 血手幽灵 Bloody 鼠标 1956 3050",
    "id": "bloody-3050"
  },
  "bloody-3051": {
    "label": "血手幽灵 Bloody R73 Pro Duo 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3051",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Pro Duo 血手幽灵 Bloody 鼠标 1956 3051",
    "id": "bloody-3051"
  },
  "bloody-3078": {
    "label": "血手幽灵 Bloody R72 Ultra Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3078",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Ultra Duo3 血手幽灵 Bloody 鼠标 1956 3078",
    "id": "bloody-3078"
  },
  "bloody-3079": {
    "label": "血手幽灵 Bloody R72 Pro Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3079",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Pro Duo3 血手幽灵 Bloody 鼠标 1956 3079",
    "id": "bloody-3079"
  },
  "bloody-3080": {
    "label": "血手幽灵 Bloody R73 Ultra Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3080",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Ultra Duo3 血手幽灵 Bloody 鼠标 1956 3080",
    "id": "bloody-3080"
  },
  "bloody-3081": {
    "label": "血手幽灵 Bloody R73 Pro Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3081",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Pro Duo3 血手幽灵 Bloody 鼠标 1956 3081",
    "id": "bloody-3081"
  },
  "bloody-3117": {
    "label": "血手幽灵 Bloody R76 Ultra Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3117",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R76 Ultra Duo3 血手幽灵 Bloody 鼠标 1956 3117",
    "id": "bloody-3117"
  },
  "bloody-3118": {
    "label": "血手幽灵 Bloody R76 Pro Duo3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3118",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R76 Pro Duo3 血手幽灵 Bloody 鼠标 1956 3118",
    "id": "bloody-3118"
  },
  "bloody-3154": {
    "label": "血手幽灵 Bloody R72A2 Ultra 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3154",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72A2 Ultra 血手幽灵 Bloody 鼠标 1956 3154",
    "id": "bloody-3154"
  },
  "bloody-3082": {
    "label": "血手幽灵 Bloody R72 Ultra3 鼠标（3082）",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3082",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "血手幽灵 Bloody R72 Ultra3 鼠标（3082） 1956 3082 3031 3064 3088 2088",
    "id": "bloody-3082"
  },
  "bloody-3083": {
    "label": "血手幽灵 Bloody R72 Pro3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3083",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Pro3 血手幽灵 Bloody 鼠标 1956 3083",
    "id": "bloody-3083"
  },
  "bloody-3084": {
    "label": "血手幽灵 Bloody R73 Ultra3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3084",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Ultra3 血手幽灵 Bloody 鼠标 1956 3084",
    "id": "bloody-3084"
  },
  "bloody-3085": {
    "label": "血手幽灵 Bloody R73 Pro3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3085",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73 Pro3 血手幽灵 Bloody 鼠标 1956 3085",
    "id": "bloody-3085"
  },
  "bloody-3115": {
    "label": "血手幽灵 Bloody R76 Ultra3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3115",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R76 Ultra3 血手幽灵 Bloody 鼠标 1956 3115",
    "id": "bloody-3115"
  },
  "bloody-3116": {
    "label": "血手幽灵 Bloody R76 Pro3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3116",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R76 Pro3 血手幽灵 Bloody 鼠标 1956 3116",
    "id": "bloody-3116"
  },
  "bloody-3139": {
    "label": "血手幽灵 Bloody R77 Ultra3 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3139",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R77 Ultra3 血手幽灵 Bloody 鼠标 1956 3139",
    "id": "bloody-3139"
  },
  "bloody-2149": {
    "label": "血手幽灵 Bloody R73-61F Ultra 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "2149",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73-61F Ultra 血手幽灵 Bloody 鼠标 1956 2149",
    "id": "bloody-2149"
  },
  "bloody-2150": {
    "label": "血手幽灵 Bloody R73-61F Pro 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "2150",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R73-61F Pro 血手幽灵 Bloody 鼠标 1956 2150",
    "id": "bloody-2150"
  },
  "bloody-1149": {
    "label": "血手幽灵 Bloody R72 Ultra+60E 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "1149",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Ultra+60E 血手幽灵 Bloody 鼠标 1956 1149",
    "id": "bloody-1149"
  },
  "bloody-1150": {
    "label": "血手幽灵 Bloody R72 Pro+60E 鼠标",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "1150",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "Bloody R72 Pro+60E 血手幽灵 Bloody 鼠标 1956 1150",
    "id": "bloody-1150"
  },
  "bloody-3165": {
    "label": "血手幽灵 Bloody R72 Ultra3 鼠标（3165）",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3165",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "血手幽灵 Bloody R72 Ultra3 鼠标（3165） 1956 3165 3031 3064 3088 2088",
    "id": "bloody-3165"
  },
  "bloody-3172": {
    "label": "血手幽灵 Bloody R72 Ultra Duo 鼠标（3172）",
    "vendor": "血手幽灵 Bloody",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "bloody-esignal",
    "known_ids": [
      {
        "vid": "1956",
        "pid": "3172",
        "wired_pid": ""
      },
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
      }
    ],
    "products": [],
    "keywords": "血手幽灵 Bloody R72 Ultra Duo 鼠标（3172） 1956 3172 3031 3064 3088 2088",
    "id": "bloody-3172"
  },
  "redragon-m913-impact-elite": {
    "label": "红龙 Redragon M913 Impact Elite 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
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
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M913 Impact Elite 鼠标",
    "id": "redragon-m913-impact-elite"
  },
  "redragon-m915rgb-wl": {
    "label": "红龙 Redragon M915RGB-WL 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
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
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M915RGB-WL 鼠标",
    "id": "redragon-m915rgb-wl"
  },
  "aqirys-polaris-wireless": {
    "label": "AQIRYS Polaris Wireless 鼠标",
    "vendor": "AQIRYS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "FA0C",
        "wired_pid": ""
      },
      {
        "vid": "25A7",
        "pid": "FA0F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AQIRYS Polaris Wireless 鼠标",
    "id": "aqirys-polaris-wireless"
  },
  "xtrfy-m4-rgb-wireless": {
    "label": "Xtrfy M4 RGB Wireless 鼠标",
    "vendor": "Xtrfy",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "FA99",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Xtrfy M4 RGB Wireless 鼠标",
    "id": "xtrfy-m4-rgb-wireless"
  },
  "ardor-gaming-prime": {
    "label": "ARDOR GAMING Prime 鼠标",
    "vendor": "ARDOR GAMING",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "FA59",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "ARDOR GAMING Prime 鼠标",
    "id": "ardor-gaming-prime"
  },
  "ironcat-one-pro": {
    "label": "Ironcat One Pro 鼠标",
    "vendor": "Ironcat",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
      {
        "vid": "25A7",
        "pid": "FA3F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Ironcat One Pro 鼠标",
    "id": "ironcat-one-pro"
  },
  "redragon-sniper-pro": {
    "label": "红龙 Redragon Sniper Pro 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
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
    "products": [],
    "keywords": "红龙 Redragon Sniper Pro 鼠标",
    "id": "redragon-sniper-pro"
  },
  "redragon-vampire-elite": {
    "label": "红龙 Redragon Vampire Elite 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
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
    "products": [],
    "keywords": "红龙 Redragon Vampire Elite 鼠标",
    "id": "redragon-vampire-elite"
  },
  "xtrfy-m8w": {
    "label": "Xtrfy M8W 鼠标",
    "vendor": "Xtrfy",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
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
    "products": [],
    "keywords": "Xtrfy M8W 鼠标",
    "id": "xtrfy-m8w"
  },
  "fantech-helios-pro-xd3": {
    "label": "Fantech Helios Pro XD3 鼠标",
    "vendor": "Fantech",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "areson-25a7",
    "known_ids": [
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
    "products": [],
    "keywords": "Fantech Helios Pro XD3 鼠标",
    "id": "fantech-helios-pro-xd3"
  },
  "madlions-mad-g": {
    "label": "MADLIONS MAD G 鼠标",
    "vendor": "MADLIONS",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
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
      }
    ],
    "products": [],
    "keywords": "MADLIONS MAD G 鼠标 373B 100F 100D 1010",
    "id": "madlions-mad-g"
  },
  "atk-x1-holtek": {
    "label": "艾泰克 ATK X1 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10D8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK X1 鼠标 373B 10D8",
    "id": "atk-x1-holtek"
  },
  "atk-a9-pro-holtek": {
    "label": "艾泰克 ATK A9 PRO 鼠标",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "112D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK A9 PRO 鼠标 373B 112D",
    "id": "atk-a9-pro-holtek"
  },
  "atk-holtek-1k-receiver": {
    "label": "艾泰克 ATK 1K 无线鼠标接收器（Holtek）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10F0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK 1K 无线接收器 Holtek 373B 10F0",
    "id": "atk-holtek-1k-receiver"
  },
  "atk-holtek-8k-receiver": {
    "label": "艾泰克 ATK 8K 无线鼠标接收器（Holtek）",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "10F1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK 8K 无线接收器 Holtek 373B 10F1",
    "id": "atk-holtek-8k-receiver"
  },
  "atk-8k-nano-receiver": {
    "label": "艾泰克 ATK 8K Nano 无线接收器",
    "vendor": "艾泰克 ATK",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "1178",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK 8K Nano 无线接收器 373B 1178",
    "id": "atk-8k-nano-receiver"
  },
  "cherry-mw5500": {
    "label": "樱桃 CHERRY MW 5500 鼠标",
    "vendor": "樱桃 CHERRY",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "0133",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "樱桃 CHERRY MW 5500 鼠标 046A 0133",
    "id": "cherry-mw5500"
  },
  "turtle-beach-stealth700x-gen3": {
    "label": "乌龟海岸 Turtle Beach Stealth 700X Gen 3 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "icon": "headset",
    "link": "2.4G",
    "profile": "turtle-beach-stealth700",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "2251",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2267",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2253",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Turtle Beach Stealth 700X Gen 3 耳机 10F5 2251 2267 2253",
    "id": "turtle-beach-stealth700x-gen3"
  },
  "turtle-beach-stealth700pc-gen3": {
    "label": "乌龟海岸 Turtle Beach Stealth 700PC Gen 3 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "icon": "headset",
    "link": "2.4G",
    "profile": "turtle-beach-stealth700",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "2262",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2253",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Turtle Beach Stealth 700PC Gen 3 耳机 10F5 2262 2253",
    "id": "turtle-beach-stealth700pc-gen3"
  },
  "turtle-beach-stealth700p-gen3": {
    "label": "乌龟海岸 Turtle Beach Stealth 700P Gen 3 耳机",
    "vendor": "乌龟海岸 Turtle Beach",
    "icon": "headset",
    "link": "2.4G",
    "profile": "turtle-beach-stealth700",
    "known_ids": [
      {
        "vid": "10F5",
        "pid": "226B",
        "wired_pid": ""
      },
      {
        "vid": "10F5",
        "pid": "2253",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Turtle Beach Stealth 700P Gen 3 耳机 10F5 226B 2253",
    "id": "turtle-beach-stealth700p-gen3"
  },
  "atk-mercury": {
    "label": "艾泰克 ATK Mercury I / M1 耳机",
    "vendor": "艾泰克 ATK",
    "icon": "headset",
    "link": "2.4G",
    "profile": "atk-mercury",
    "known_ids": [
      {
        "vid": "373B",
        "pid": "107C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "艾泰克 ATK Mercury I M1 耳机 373B 107C",
    "id": "atk-mercury"
  },
  "scyrox-v12m": {
    "label": "赛洛斯 Scyrox V12M 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-v12m",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "0006",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛洛斯 Scyrox V12M 鼠标 395A 0006",
    "id": "scyrox-v12m"
  },
  "scyrox-v12m-ultra": {
    "label": "赛洛斯 Scyrox V12M Ultra 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-v12m-ultra",
    "known_ids": [
      {
        "vid": "395A",
        "pid": "000A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛洛斯 Scyrox V12M Ultra 鼠标 395A 000A",
    "id": "scyrox-v12m-ultra"
  },
  "alienware-pro-wireless": {
    "label": "外星人 Alienware Pro Wireless 键盘",
    "vendor": "外星人 Alienware",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "alienware-pro-wireless",
    "known_ids": [
      {
        "vid": "413C",
        "pid": "211D",
        "wired_pid": ""
      }
    ],
    "products": [
      "alienware pro kb"
    ],
    "keywords": "外星人 Alienware Pro Wireless 键盘 413C 211D Alienware Pro KB Gaming Receiver",
    "id": "alienware-pro-wireless"
  },
  "redragon-m602-ks": {
    "label": "红龙 Redragon M602-KS 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "002F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M602-KS 鼠标 002F",
    "id": "redragon-m602-ks"
  },
  "redragon-m690-pro": {
    "label": "红龙 Redragon M690 Pro 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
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
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M690 Pro 鼠标 002F 002E",
    "id": "redragon-m690-pro"
  },
  "redragon-m910-ks": {
    "label": "红龙 Redragon M910-KS 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "002F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M910-KS 鼠标 002F",
    "id": "redragon-m910-ks"
  },
  "redragon-m811-pro": {
    "label": "红龙 Redragon M811 Pro 鼠标",
    "vendor": "红龙 Redragon",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "002F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "红龙 Redragon M811 Pro 鼠标 002F",
    "id": "redragon-m811-pro"
  },
  "hator-pulsar-sinowealth": {
    "label": "HATOR Pulsar 鼠标",
    "vendor": "HATOR",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "002E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "HATOR Pulsar 鼠标 002E",
    "id": "hator-pulsar-sinowealth"
  },
  "lenovo-legion-m500": {
    "label": "联想拯救者 Legion M500 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "009A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "联想拯救者 Legion M500 鼠标 009A",
    "id": "lenovo-legion-m500"
  },
  "lenovo-sinowealth-mouse": {
    "label": "联想 Lenovo 无线鼠标（Sinowealth 接收器）",
    "vendor": "联想 Lenovo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "联想 Lenovo 无线鼠标（Sinowealth 接收器） 17EF 617E 618B 6166",
    "id": "lenovo-sinowealth-mouse"
  },
  "trust-redex-v2": {
    "label": "Trust REDEX V2 鼠标",
    "vendor": "Trust",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "sinowealth-258a-002f",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "0320",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Trust REDEX V2 鼠标 145F:0320",
    "id": "trust-redex-v2"
  },
  "vgn-zhouting-pro": {
    "label": "VGN OMNISOUND 周听 Pro 耳机",
    "vendor": "VGN",
    "icon": "headset",
    "link": "2.4G",
    "profile": "vgn-zhouting-pro",
    "known_ids": [
      {
        "vid": "372E",
        "pid": "10BB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "VGN OMNISOUND 周听 Pro ZHOUTING 耳机 372E 10BB",
    "id": "vgn-zhouting-pro"
  },
  "skn-qinglong-4": {
    "label": "SKN 青龙 4.0 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qinglong",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D028",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青龙 4.0 键盘 362D D028",
    "id": "skn-qinglong-4"
  },
  "skn-qinglong-ultra-link-8k": {
    "label": "SKN 青龙 Ultra-Link 8K 键盘",
    "vendor": "SKN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "skn-qinglong",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D028",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "SKN 青龙 Ultra-Link 8K 键盘 362D D028",
    "id": "skn-qinglong-ultra-link-8k"
  },
  "yunzii-b87": {
    "label": "Yunzii B87 键盘",
    "vendor": "Yunzii",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ichip-keyboard",
    "known_ids": [
      {
        "vid": "056D",
        "pid": "C077",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Yunzii B87 I-CHIP 无线键盘 056D C077",
    "id": "yunzii-b87"
  },
  "magegee-light87": {
    "label": "MageGee Light87 键盘",
    "vendor": "MageGee",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ichip-keyboard",
    "known_ids": [
      {
        "vid": "056D",
        "pid": "C077",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "MageGee Light87 I-CHIP 无线键盘 056D C077",
    "id": "magegee-light87"
  },
  "aula-f87s-65b": {
    "label": "狼蛛 AULA F87S 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEF9",
        "wired_pid": ""
      }
    ],
    "products": [
      "f87s"
    ],
    "keywords": "狼蛛 AULA F87S 键盘 0C45 FEF9",
    "id": "aula-f87s-65b"
  },
  "weikav-nut75": {
    "label": "WEIKAV NUT75 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEF9",
        "wired_pid": ""
      }
    ],
    "products": [
      "nut75"
    ],
    "keywords": "WEIKAV NUT75 键盘 0C45 FEF9",
    "id": "weikav-nut75"
  },
  "weikav-nut87": {
    "label": "WEIKAV NUT87 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEF9",
        "wired_pid": ""
      }
    ],
    "products": [
      "nut87"
    ],
    "keywords": "WEIKAV NUT87 键盘 0C45 FEF9",
    "id": "weikav-nut87"
  },
  "weikav-vega108": {
    "label": "WEIKAV VEGA108 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEF9",
        "wired_pid": ""
      }
    ],
    "products": [
      "vega108"
    ],
    "keywords": "WEIKAV VEGA108 键盘 0C45 FEF9",
    "id": "weikav-vega108"
  },
  "weikav-nut21": {
    "label": "WEIKAV NUT21 键盘",
    "vendor": "WEIKAV",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFA",
        "wired_pid": ""
      }
    ],
    "products": [
      "nut21"
    ],
    "keywords": "WEIKAV NUT21 键盘 0C45 FEFA",
    "id": "weikav-nut21"
  },
  "ganss-gs3108t": {
    "label": "高斯 GANSS GS3108T 键盘",
    "vendor": "高斯 GANSS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-keyboard-65b",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFA",
        "wired_pid": ""
      }
    ],
    "products": [
      "gs3108"
    ],
    "keywords": "高斯 GANSS GS3108T 键盘 0C45 FEFA",
    "id": "ganss-gs3108t"
  },
  "wlmouse-beast-x-max": {
    "label": "万灵竞记 WLmouse Beast X Max 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "wlmouse-beast",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A880",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WLmouse Beast X Max 鼠标 36A7 A880",
    "id": "wlmouse-beast-x-max"
  },
  "wlmouse-beast-x-mini-pro": {
    "label": "万灵竞记 WLmouse Beast X Mini Pro 鼠标",
    "vendor": "万灵竞记 WLmouse",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "wlmouse-beast",
    "known_ids": [
      {
        "vid": "36A7",
        "pid": "A868",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "WLmouse Beast X Mini Pro 鼠标 36A7 A868",
    "id": "wlmouse-beast-x-mini-pro"
  },
  "cooler-master-mm712": {
    "label": "酷冷至尊 Cooler Master MM712 鼠标",
    "vendor": "酷冷至尊 Cooler Master",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "cooler-master-mm712",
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
      }
    ],
    "products": [],
    "keywords": "Cooler Master MM712 鼠标 2516 0169 01B7",
    "id": "cooler-master-mm712"
  },
  "cooler-master-mm731": {
    "label": "酷冷至尊 Cooler Master MM731 鼠标",
    "vendor": "酷冷至尊 Cooler Master",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "cooler-master-mm712",
    "known_ids": [
      {
        "vid": "2516",
        "pid": "0167",
        "wired_pid": ""
      },
      {
        "vid": "2516",
        "pid": "01B7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Cooler Master MM731 鼠标 2516 0167 01B7",
    "id": "cooler-master-mm731"
  },
  "lamzu-inca": {
    "label": "兰族 LAMZU Inca 鼠标",
    "vendor": "兰族 LAMZU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lamzu-inca",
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
    "products": [],
    "keywords": "LAMZU Inca 鼠标 37B0 0009 000F 0010",
    "id": "lamzu-inca"
  },
  "akko-monsgeek-2g4-kb": {
    "label": "艾酷 Akko / 魔极客 MonsGeek 2.4G 无线键盘（3151:5038 接收器）",
    "vendor": "艾酷 Akko",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard-2",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5038",
        "wired_pid": ""
      }
    ],
    "products": [
      "2.4g wireless keyboard"
    ],
    "keywords": "艾酷 Akko 魔极客 MonsGeek 2.4G 键盘 3151 5038",
    "id": "akko-monsgeek-2g4-kb"
  },
  "rongyuan-keyboard-2": {
    "label": "容源 Rongyuan 2.4G 键盘接收器（扩展 PID）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard-2",
    "known_ids": [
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
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 键盘接收器 3151 4014 4017 4021",
    "id": "rongyuan-keyboard-2"
  },
  "valkyrie-vk-m1-pro": {
    "id": "valkyrie-vk-m1-pro",
    "label": "瓦尔基里 Valkyrie VK M1 PRO 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A301",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m1 pro"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M1 PRO 鼠标 瓦尔基里 Valkyrie"
  },
  "valkyrie-vk-m2": {
    "id": "valkyrie-vk-m2",
    "label": "瓦尔基里 Valkyrie VK M2 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m2"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M2 鼠标 瓦尔基里 Valkyrie"
  },
  "valkyrie-vk-m3": {
    "id": "valkyrie-vk-m3",
    "label": "瓦尔基里 Valkyrie VK M3 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m3"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M3 鼠标 瓦尔基里 Valkyrie"
  },
  "valkyrie-vk-m5-pro": {
    "id": "valkyrie-vk-m5-pro",
    "label": "瓦尔基里 Valkyrie VK M5 PRO 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m5 pro"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M5 PRO 鼠标 瓦尔基里 Valkyrie"
  },
  "valkyrie-vk-m3-basic": {
    "id": "valkyrie-vk-m3-basic",
    "label": "瓦尔基里 Valkyrie VK M3 Basic 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      },
      {
        "vid": "374A",
        "pid": "A322",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m3 basic"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M3 Basic 鼠标 瓦尔基里 Valkyrie"
  },
  "valkyrie-vk-m5": {
    "id": "valkyrie-vk-m5",
    "label": "瓦尔基里 Valkyrie VK M5 鼠标",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "valkyrie-vk",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk m5"
    ],
    "keywords": "瓦尔基里 Valkyrie VK M5 鼠标 瓦尔基里 Valkyrie"
  },
  "rawm-leviathan-v4": {
    "id": "rawm-leviathan-v4",
    "label": "RAWM Leviathan V4 鼠标",
    "vendor": "RAWM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rawm-mouse",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "2346",
        "wired_pid": ""
      }
    ],
    "products": [
      "leviathan v4"
    ],
    "keywords": "RAWM Leviathan V4 鼠标 RAWM"
  },
  "rawm-sa-mh01": {
    "id": "rawm-sa-mh01",
    "label": "RAWM SA-MH01 鼠标",
    "vendor": "RAWM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rawm-mouse",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "232A",
        "wired_pid": ""
      }
    ],
    "products": [
      "sa-mh01"
    ],
    "keywords": "RAWM SA-MH01 鼠标 RAWM"
  },
  "rawm-sa-sh01": {
    "id": "rawm-sa-sh01",
    "label": "RAWM SA-SH01 鼠标",
    "vendor": "RAWM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rawm-mouse",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "232A",
        "wired_pid": ""
      }
    ],
    "products": [
      "sa-sh01"
    ],
    "keywords": "RAWM SA-SH01 鼠标 RAWM"
  },
  "rawm-es21": {
    "id": "rawm-es21",
    "label": "RAWM ES21 鼠标",
    "vendor": "RAWM",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rawm-mouse",
    "known_ids": [
      {
        "vid": "1915",
        "pid": "232A",
        "wired_pid": ""
      }
    ],
    "products": [
      "es21"
    ],
    "keywords": "RAWM ES21 鼠标 RAWM"
  },
  "corsair-dark-core-rgb-pro-se": {
    "id": "corsair-dark-core-rgb-pro-se",
    "label": "海盗船 Corsair Dark Core RGB Pro SE 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B7F",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B7E",
        "wired_pid": ""
      }
    ],
    "products": [
      "dark core rgb pro se"
    ],
    "keywords": "海盗船 Corsair Dark Core RGB Pro SE 鼠标 海盗船 Corsair"
  },
  "corsair-m65-rgb-ultra-wireless": {
    "id": "corsair-m65-rgb-ultra-wireless",
    "label": "海盗船 Corsair M65 RGB Ultra Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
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
      }
    ],
    "products": [
      "m65 rgb ultra"
    ],
    "keywords": "海盗船 Corsair M65 RGB Ultra Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-m75-wireless": {
    "id": "corsair-m75-wireless",
    "label": "海盗船 Corsair M75 Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BDC",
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
      }
    ],
    "products": [
      "m75 wireless"
    ],
    "keywords": "海盗船 Corsair M75 Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-m75-air": {
    "id": "corsair-m75-air",
    "label": "海盗船 Corsair M75 Air 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BF2",
        "wired_pid": ""
      }
    ],
    "products": [
      "m75 air"
    ],
    "keywords": "海盗船 Corsair M75 Air 鼠标 海盗船 Corsair"
  },
  "corsair-m55-wireless": {
    "id": "corsair-m55-wireless",
    "label": "海盗船 Corsair M55 Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BFB",
        "wired_pid": ""
      }
    ],
    "products": [
      "m55 wireless"
    ],
    "keywords": "海盗船 Corsair M55 Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-scimitar-elite-wireless-se": {
    "id": "corsair-scimitar-elite-wireless-se",
    "label": "海盗船 Corsair Scimitar Elite Wireless SE 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B00",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "2B22",
        "wired_pid": ""
      }
    ],
    "products": [
      "scimitar elite wireless se"
    ],
    "keywords": "海盗船 Corsair Scimitar Elite Wireless SE 鼠标 海盗船 Corsair"
  },
  "corsair-scimitar-rgb-elite-wireless": {
    "id": "corsair-scimitar-rgb-elite-wireless",
    "label": "海盗船 Corsair Scimitar RGB Elite Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BDB",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD4",
        "wired_pid": ""
      }
    ],
    "products": [
      "scimitar rgb elite"
    ],
    "keywords": "海盗船 Corsair Scimitar RGB Elite Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-k65-plus-wireless": {
    "id": "corsair-k65-plus-wireless",
    "label": "海盗船 Corsair K65 PLUS Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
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
      }
    ],
    "products": [
      "k65 plus"
    ],
    "keywords": "海盗船 Corsair K65 PLUS Wireless 键盘 海盗船 Corsair"
  },
  "corsair-dark-core-rgb-pro": {
    "id": "corsair-dark-core-rgb-pro",
    "label": "海盗船 Corsair Dark Core RGB Pro 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B81",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B80",
        "wired_pid": ""
      }
    ],
    "products": [
      "dark core rgb pro"
    ],
    "keywords": "海盗船 Corsair Dark Core RGB Pro 鼠标 海盗船 Corsair"
  },
  "corsair-harpoon-rgb-wireless": {
    "id": "corsair-harpoon-rgb-wireless",
    "label": "海盗船 Corsair Harpoon RGB Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B65",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B5E",
        "wired_pid": ""
      }
    ],
    "products": [
      "harpoon rgb wireless"
    ],
    "keywords": "海盗船 Corsair Harpoon RGB Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-harpoon-v2-wireless": {
    "id": "corsair-harpoon-v2-wireless",
    "label": "海盗船 Corsair Harpoon V2 Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B2E",
        "wired_pid": ""
      }
    ],
    "products": [
      "harpoon v2"
    ],
    "keywords": "海盗船 Corsair Harpoon V2 Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-ironclaw-rgb-wireless": {
    "id": "corsair-ironclaw-rgb-wireless",
    "label": "海盗船 Corsair Ironclaw RGB Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B66",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B4C",
        "wired_pid": ""
      }
    ],
    "products": [
      "ironclaw rgb wireless"
    ],
    "keywords": "海盗船 Corsair Ironclaw RGB Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-ironclaw-wireless-se": {
    "id": "corsair-ironclaw-wireless-se",
    "label": "海盗船 Corsair Ironclaw Wireless SE 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B32",
        "wired_pid": ""
      }
    ],
    "products": [
      "ironclaw wireless se"
    ],
    "keywords": "海盗船 Corsair Ironclaw Wireless SE 鼠标 海盗船 Corsair"
  },
  "corsair-k57-rgb-wireless": {
    "id": "corsair-k57-rgb-wireless",
    "label": "海盗船 Corsair K57 RGB Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B62",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1B6E",
        "wired_pid": ""
      }
    ],
    "products": [
      "k57 rgb wireless"
    ],
    "keywords": "海盗船 Corsair K57 RGB Wireless 键盘 海盗船 Corsair"
  },
  "corsair-katar-pro-wireless": {
    "id": "corsair-katar-pro-wireless",
    "label": "海盗船 Corsair Katar Pro Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B94",
        "wired_pid": ""
      }
    ],
    "products": [
      "katar pro"
    ],
    "keywords": "海盗船 Corsair Katar Pro Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-katar-elite-wireless": {
    "id": "corsair-katar-elite-wireless",
    "label": "海盗船 Corsair Katar Elite Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BDE",
        "wired_pid": ""
      }
    ],
    "products": [
      "katar elite"
    ],
    "keywords": "海盗船 Corsair Katar Elite Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-sabre-rgb-pro-wireless": {
    "id": "corsair-sabre-rgb-pro-wireless",
    "label": "海盗船 Corsair Sabre RGB Pro Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B98",
        "wired_pid": ""
      }
    ],
    "products": [
      "sabre rgb pro"
    ],
    "keywords": "海盗船 Corsair Sabre RGB Pro Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-nightsabre-wireless": {
    "id": "corsair-nightsabre-wireless",
    "label": "海盗船 Corsair Nightsabre Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BB8",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BD8",
        "wired_pid": ""
      }
    ],
    "products": [
      "nightsabre"
    ],
    "keywords": "海盗船 Corsair Nightsabre Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-darkstar-wireless": {
    "id": "corsair-darkstar-wireless",
    "label": "海盗船 Corsair Darkstar Wireless 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BB2",
        "wired_pid": ""
      }
    ],
    "products": [
      "darkstar"
    ],
    "keywords": "海盗船 Corsair Darkstar Wireless 鼠标 海盗船 Corsair"
  },
  "corsair-k100-air-wireless": {
    "id": "corsair-k100-air-wireless",
    "label": "海盗船 Corsair K100 Air Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1BAB",
        "wired_pid": ""
      },
      {
        "vid": "1B1C",
        "pid": "1BC7",
        "wired_pid": ""
      }
    ],
    "products": [
      "k100 air"
    ],
    "keywords": "海盗船 Corsair K100 Air Wireless 键盘 海盗船 Corsair"
  },
  "corsair-k70-pro-mini-wireless": {
    "id": "corsair-k70-pro-mini-wireless",
    "label": "海盗船 Corsair K70 Pro Mini Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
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
      }
    ],
    "products": [
      "k70 pro mini"
    ],
    "keywords": "海盗船 Corsair K70 Pro Mini Wireless 键盘 海盗船 Corsair"
  },
  "corsair-k70-core-tkl-wireless": {
    "id": "corsair-k70-core-tkl-wireless",
    "label": "海盗船 Corsair K70 Core TKL Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B02",
        "wired_pid": ""
      }
    ],
    "products": [
      "k70 core tkl"
    ],
    "keywords": "海盗船 Corsair K70 Core TKL Wireless 键盘 海盗船 Corsair"
  },
  "corsair-makr-75": {
    "id": "corsair-makr-75",
    "label": "海盗船 Corsair MAKR 75 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-bragi",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B04",
        "wired_pid": ""
      }
    ],
    "products": [
      "makr 75"
    ],
    "keywords": "海盗船 Corsair MAKR 75 键盘 海盗船 Corsair"
  },
  "lunacy-one": {
    "id": "lunacy-one",
    "label": "Lunacy One 鼠标",
    "vendor": "Lunacy",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F53C",
        "wired_pid": ""
      }
    ],
    "products": [
      "lunacy one"
    ],
    "keywords": "Lunacy One 鼠标 Lunacy"
  },
  "mchose-a5": {
    "id": "mchose-a5",
    "label": "迈从 MCHOSE A5 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F553",
        "wired_pid": ""
      }
    ],
    "products": [
      "mchose a5"
    ],
    "keywords": "迈从 MCHOSE A5 鼠标 迈从 MCHOSE"
  },
  "scyrox-v8s-turbo-8k": {
    "id": "scyrox-v8s-turbo-8k",
    "label": "赛洛斯 Scyrox V8S Turbo 8K 鼠标",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-8k",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F517",
        "wired_pid": ""
      }
    ],
    "products": [
      "v8s",
      "turbo 8k"
    ],
    "keywords": "Scyrox V8S Turbo 8K 鼠标"
  },
  "scyrox-v8s-wired": {
    "id": "scyrox-v8s-wired",
    "label": "赛洛斯 Scyrox V8S 鼠标（有线）",
    "vendor": "赛洛斯 Scyrox",
    "icon": "mouse",
    "link": "USB",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F515",
        "wired_pid": ""
      }
    ],
    "products": [
      "v8s"
    ],
    "keywords": "Scyrox V8S 有线鼠标"
  },
  "ajazz-ahub-t520": {
    "label": "黑爵 AJAZZ T520 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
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
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ T520 鼠标 363C ED01 ED02 ED50 ED51",
    "id": "ajazz-ahub-t520"
  },
  "ajazz-ahub-aj200": {
    "label": "黑爵 AJAZZ AJ200 / AJ200P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ200 AJ200P 鼠标 363C ED03 ED05 ED07 ED08 FC08 ED09 ED0A FC0A ED0B ED0C FC0C ED1B ED1C FC1C ED1D ED1E FC1E ED25 ED26 FC26",
    "id": "ajazz-ahub-aj200"
  },
  "ajazz-ahub-aj200p-nl-ai-mc": {
    "label": "黑爵 AJAZZ AJ200P NL AI MC 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "ED06",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED00",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ200P NL AI MC 鼠标 363C ED00 ED06",
    "id": "ajazz-ahub-aj200p-nl-ai-mc"
  },
  "ajazz-ahub-aj139-v4": {
    "label": "黑爵 AJAZZ AJ139 V4 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ139 V4 鼠标 363C ED52 ED53 ED54 ED55 ED56 ED57 ED58 ED59 ED5A ED5B ED5C ED5D ED5E ED5F",
    "id": "ajazz-ahub-aj139-v4"
  },
  "ajazz-ahub-aj139p": {
    "label": "黑爵 AJAZZ AJ139P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ139P 鼠标 363C ED0E ED0F ED10 ED11 ED27 ED28 ED29 ED2A",
    "id": "ajazz-ahub-aj139p"
  },
  "ajazz-ahub-aj159-v3": {
    "label": "黑爵 AJAZZ AJ159 V3 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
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
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ159 V3 鼠标 363C ED12 ED13 ED15 ED16 ED17 ED18 ED21 ED22",
    "id": "ajazz-ahub-aj159-v3"
  },
  "ajazz-ahub-aj135-v2-ultra": {
    "label": "黑爵 AJAZZ AJ135 V2 Ultra 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
      {
        "vid": "363C",
        "pid": "ED2B",
        "wired_pid": ""
      },
      {
        "vid": "363C",
        "pid": "ED2C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AJ135 V2 Ultra 鼠标 363C ED2B ED2C",
    "id": "ajazz-ahub-aj135-v2-ultra"
  },
  "bow-mb163p": {
    "label": "BOW MB163P 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-ahub",
    "known_ids": [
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
    "products": [],
    "keywords": "BOW MB163P 鼠标 363C EF01 EF02",
    "id": "bow-mb163p"
  },
  "nuphy-kick75": {
    "label": "NuPhy Kick75 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "1026",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1027",
        "wired_pid": ""
      }
    ],
    "products": [
      "kick75"
    ],
    "keywords": "NuPhy Kick75 键盘 19F5 1026 19F5 1027",
    "id": "nuphy-kick75"
  },
  "nuphy-air75-v3": {
    "label": "NuPhy Air75 V3 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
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
      }
    ],
    "products": [
      "air75 v3"
    ],
    "keywords": "NuPhy Air75 V3 键盘 19F5 1028 19F5 1029 19F5 102A",
    "id": "nuphy-air75-v3"
  },
  "nuphy-halo75-lite": {
    "label": "NuPhy Halo75 Lite 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "102C",
        "wired_pid": ""
      }
    ],
    "products": [
      "halo75 lite"
    ],
    "keywords": "NuPhy Halo75 Lite 键盘 19F5 102C",
    "id": "nuphy-halo75-lite"
  },
  "nuphy-halo96-lite": {
    "label": "NuPhy Halo96 Lite 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "102E",
        "wired_pid": ""
      }
    ],
    "products": [
      "halo96 lite"
    ],
    "keywords": "NuPhy Halo96 Lite 键盘 19F5 102E",
    "id": "nuphy-halo96-lite"
  },
  "nuphy-halo65-lite": {
    "label": "NuPhy Halo65 Lite 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "102F",
        "wired_pid": ""
      }
    ],
    "products": [
      "halo65 lite"
    ],
    "keywords": "NuPhy Halo65 Lite 键盘 19F5 102F",
    "id": "nuphy-halo65-lite"
  },
  "nuphy-air100-v3": {
    "label": "NuPhy Air100 V3 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "102D",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "1039",
        "wired_pid": ""
      },
      {
        "vid": "19F5",
        "pid": "103F",
        "wired_pid": ""
      }
    ],
    "products": [
      "air100 v3"
    ],
    "keywords": "NuPhy Air100 V3 键盘 19F5 102D 19F5 1039 19F5 103F",
    "id": "nuphy-air100-v3"
  },
  "nuphy-node75": {
    "label": "NuPhy Node75 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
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
      }
    ],
    "products": [
      "node75"
    ],
    "keywords": "NuPhy Node75 键盘 19F5 1030 19F5 1031 19F5 1032 19F5 1033 19F5 1034 19F5 1035",
    "id": "nuphy-node75"
  },
  "nuphy-halo75-v2": {
    "label": "NuPhy Halo75 V2 键盘（19F5:1043）",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "1043",
        "wired_pid": ""
      }
    ],
    "products": [
      "halo75 v2"
    ],
    "keywords": "NuPhy Halo75 V2 键盘（19F5:1043） 19F5 1043",
    "id": "nuphy-halo75-v2"
  },
  "nuphy-halo96-v2": {
    "label": "NuPhy Halo96 V2 键盘",
    "vendor": "NuPhy",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "nuphy-io",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "1044",
        "wired_pid": ""
      }
    ],
    "products": [
      "halo96 v2"
    ],
    "keywords": "NuPhy Halo96 V2 键盘 19F5 1044",
    "id": "nuphy-halo96-v2"
  },
  "rk-r99": {
    "label": "Royal Kludge RK R99 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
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
        "pid": "A02C",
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
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R99 键盘 19F5 8F1F 19F5 8F21 19F5 A02C 19F5 A043 19F5 A045",
    "id": "rk-r99"
  },
  "rk-k99": {
    "label": "Royal Kludge RK K99 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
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
        "pid": "A049",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK K99 键盘 19F5 8F22 19F5 A01C 19F5 A049",
    "id": "rk-k99"
  },
  "rk-r87-pro-v2": {
    "label": "Royal Kludge RK R87 Pro V2 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "A021",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R87 Pro V2 键盘 19F5 A021",
    "id": "rk-r87-pro-v2"
  },
  "rk-r98-pro-gt": {
    "label": "Royal Kludge RK R98 Pro GT 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "A042",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK R98 Pro GT 键盘 19F5 A042",
    "id": "rk-r98-pro-gt"
  },
  "rk-t87": {
    "label": "Royal Kludge RK T87 键盘",
    "vendor": "Royal Kludge",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
      {
        "vid": "19F5",
        "pid": "A024",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Royal Kludge RK T87 键盘 19F5 A024",
    "id": "rk-t87"
  },
  "aula-l9-base": {
    "label": "狼蛛 AULA L9 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28F7",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA L9 鼠标 38A6 28F7 28F9",
    "id": "aula-l9-base"
  },
  "aula-l9-ultra-plus": {
    "label": "狼蛛 AULA L9 Ultra+ 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-l9",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F1E",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28FD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA L9 Ultra+ 鼠标 38A6 2F1E 28FD",
    "id": "aula-l9-ultra-plus"
  },
  "aula-sc800-max": {
    "label": "狼蛛 AULA SC800 Max 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EE0",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28E9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC800 Max 鼠标 38A6 2EE0 28E9",
    "id": "aula-sc800-max"
  },
  "aula-sc880-max": {
    "label": "狼蛛 AULA SC880 Max 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28E7",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC880 Max 鼠标 38A6 28E7 28F9",
    "id": "aula-sc880-max"
  },
  "aula-sc880-ultra": {
    "label": "狼蛛 AULA SC880 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28FF",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC880 Ultra 鼠标 38A6 28FF 28F9",
    "id": "aula-sc880-ultra"
  },
  "aula-x5-max": {
    "label": "狼蛛 AULA X5 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28E8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X5 MAX 鼠标 38A6 28E8 28F9",
    "id": "aula-x5-max"
  },
  "aula-x5-ultra": {
    "label": "狼蛛 AULA X5 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F08",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X5 Ultra 鼠标 38A6 2F08 28F9",
    "id": "aula-x5-ultra"
  },
  "aula-x5-mini": {
    "label": "狼蛛 AULA X5 mini 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F10",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X5 mini 鼠标 38A6 2F10",
    "id": "aula-x5-mini"
  },
  "aula-x6-max": {
    "label": "狼蛛 AULA X6 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F0A",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X6 MAX 鼠标 38A6 2F0A 28F9",
    "id": "aula-x6-max"
  },
  "aula-x7-max": {
    "label": "狼蛛 AULA X7 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F0E",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X7 MAX 鼠标 38A6 2F0E 28F9",
    "id": "aula-x7-max"
  },
  "aula-x9-ultra": {
    "label": "狼蛛 AULA X9 Ultra 鼠标（38A6）",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F14",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA X9 Ultra 鼠标（38A6） 38A6 2F14 28F9",
    "id": "aula-x9-ultra"
  },
  "aula-v3-max": {
    "label": "狼蛛 AULA V3 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F18",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V3 MAX 鼠标 38A6 2F18 28F9",
    "id": "aula-v3-max"
  },
  "aula-v5-ultra": {
    "label": "狼蛛 AULA V5 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EF8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V5 Ultra 鼠标 38A6 2EF8 28F9",
    "id": "aula-v5-ultra"
  },
  "aula-v5-max": {
    "label": "狼蛛 AULA V5 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EFA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V5 MAX 鼠标 38A6 2EFA 28F9",
    "id": "aula-v5-max"
  },
  "aula-v9-ultra": {
    "label": "狼蛛 AULA V9 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EF2",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V9 Ultra 鼠标 38A6 2EF2 28F9",
    "id": "aula-v9-ultra"
  },
  "aula-v9-ultra-plus": {
    "label": "狼蛛 AULA V9 Ultra+ 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EEE",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA V9 Ultra+ 鼠标 38A6 2EEE 28F9",
    "id": "aula-v9-ultra-plus"
  },
  "aula-sc900-v2": {
    "label": "狼蛛 AULA SC900 V2 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EFC",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC900 V2 鼠标 38A6 2EFC 28F9",
    "id": "aula-sc900-v2"
  },
  "aula-sc900-v2-pro": {
    "label": "狼蛛 AULA SC900 V2 Pro 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EFE",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC900 V2 Pro 鼠标 38A6 2EFE 28F9",
    "id": "aula-sc900-v2-pro"
  },
  "aula-sc900-v2-ultra": {
    "label": "狼蛛 AULA SC900 V2 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EF4",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC900 V2 Ultra 鼠标 38A6 2EF4 28F9",
    "id": "aula-sc900-v2-ultra"
  },
  "aula-sc900-v2-master": {
    "label": "狼蛛 AULA SC900 V2 Master 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EF6",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SC900 V2 Master 鼠标 38A6 2EF6 28F9",
    "id": "aula-sc900-v2-master"
  },
  "aula-gt330b-max": {
    "label": "狼蛛 AULA GT330B MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EEC",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT330B MAX 鼠标 38A6 2EEC 28F9",
    "id": "aula-gt330b-max"
  },
  "aula-gt330b-ultra": {
    "label": "狼蛛 AULA GT330B Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F12",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT330B Ultra 鼠标 38A6 2F12 28F9",
    "id": "aula-gt330b-ultra"
  },
  "aula-gt340b-max": {
    "label": "狼蛛 AULA GT340B MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EF0",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT340B MAX 鼠标 38A6 2EF0 28F9",
    "id": "aula-gt340b-max"
  },
  "aula-gt340b-ultra": {
    "label": "狼蛛 AULA GT340B Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F16",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT340B Ultra 鼠标 38A6 2F16 28F9",
    "id": "aula-gt340b-ultra"
  },
  "aula-m9-pro-ultra": {
    "label": "狼蛛 AULA M9 Pro Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EE2",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA M9 Pro Ultra 鼠标 38A6 2EE2 2EE4",
    "id": "aula-m9-pro-ultra"
  },
  "aula-m9-pro-max": {
    "label": "狼蛛 AULA M9 Pro Max 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EE6",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA M9 Pro Max 鼠标 38A6 2EE6 2EE4",
    "id": "aula-m9-pro-max"
  },
  "aula-gt310-ultra": {
    "label": "狼蛛 AULA GT310 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EE8",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT310 Ultra 鼠标 38A6 2EE8 2EE4",
    "id": "aula-gt310-ultra"
  },
  "aula-gt310-max": {
    "label": "狼蛛 AULA GT310 MAX 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2EEA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2EE4",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA GT310 MAX 鼠标 38A6 2EEA 2EE4",
    "id": "aula-gt310-max"
  },
  "aula-g508": {
    "label": "狼蛛 AULA G508 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F00",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F04",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA G508 鼠标 38A6 2F00 2F04",
    "id": "aula-g508"
  },
  "aula-g298": {
    "label": "狼蛛 AULA G298 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F02",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "2F04",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA G298 鼠标 38A6 2F02 2F04",
    "id": "aula-g298"
  },
  "aula-si-a01": {
    "label": "狼蛛 AULA SI-A01 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F06",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SI-A01 鼠标 38A6 2F06 28F9",
    "id": "aula-si-a01"
  },
  "aula-si-a05": {
    "label": "狼蛛 AULA SI-A05 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "28EA",
        "wired_pid": ""
      },
      {
        "vid": "38A6",
        "pid": "28F9",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SI-A05 鼠标 38A6 28EA 28F9",
    "id": "aula-si-a05"
  },
  "aula-si-a15": {
    "label": "狼蛛 AULA SI-A15 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F1C",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SI-A15 鼠标 38A6 2F1C",
    "id": "aula-si-a15"
  },
  "aula-si-a15-ultra": {
    "label": "狼蛛 AULA SI-A15 Ultra 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-x5",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "2F22",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼蛛 AULA SI-A15 Ultra 鼠标 38A6 2F22",
    "id": "aula-si-a15-ultra"
  },
  "dareu-ek75": {
    "label": "达尔优 DAREU EK75 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0045",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "0101",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU EK75 键盘 260D 0045 260D 0101",
    "id": "dareu-ek75"
  },
  "dareu-z82": {
    "label": "达尔优 DAREU Z82 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0030",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU Z82 键盘 260D 0030",
    "id": "dareu-z82"
  },
  "dareu-a104": {
    "label": "达尔优 DAREU A104 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0043",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A104 键盘 260D 0043",
    "id": "dareu-a104"
  },
  "dareu-a98": {
    "label": "达尔优 DAREU A98 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0051",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A98 键盘 260D 0051",
    "id": "dareu-a98"
  },
  "dareu-a87-pro": {
    "label": "达尔优 DAREU A87 PRO 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0056",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A87 PRO 键盘 260D 0056",
    "id": "dareu-a87-pro"
  },
  "dareu-ek87-pro": {
    "label": "达尔优 DAREU EK87 PRO 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0060",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU EK87 PRO 键盘 260D 0060",
    "id": "dareu-ek87-pro"
  },
  "dareu-z82-pro": {
    "label": "达尔优 DAREU Z82 PRO 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0070",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU Z82 PRO 键盘 260D 0070",
    "id": "dareu-z82-pro"
  },
  "dareu-a75-pro": {
    "label": "达尔优 DAREU A75 PRO 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0112",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A75 PRO 键盘 260D 0112",
    "id": "dareu-a75-pro"
  },
  "dareu-a98-rt": {
    "label": "达尔优 DAREU A98 RT 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0136",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A98 RT 键盘 260D 0136",
    "id": "dareu-a98-rt"
  },
  "dareu-cool98": {
    "label": "达尔优 DAREU COOL 98 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0161",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU COOL 98 键盘 260D 0161",
    "id": "dareu-cool98"
  },
  "dareu-fk98": {
    "label": "达尔优 DAREU FK98 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0178",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU FK98 键盘 260D 0178",
    "id": "dareu-fk98"
  },
  "dareu-a104-pro-8k-v2": {
    "label": "达尔优 DAREU A104 PRO 8K V2 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0206",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A104 PRO 8K V2 键盘 260D 0206",
    "id": "dareu-a104-pro-8k-v2"
  },
  "dareu-flex87": {
    "label": "达尔优 DAREU FLEX 87 键盘",
    "vendor": "达尔优 DAREU",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0210",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU FLEX 87 键盘 260D 0210",
    "id": "dareu-flex87"
  },
  "dareu-cm610-pro": {
    "label": "达尔优 DAREU CM610 PRO 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1082",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU CM610 PRO 鼠标 260D 1082",
    "id": "dareu-cm610-pro"
  },
  "dareu-a980-pro-max": {
    "label": "达尔优 DAREU A980 PRO MAX 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1129",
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
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A980 PRO MAX 鼠标 260D 1129 260D 1150 260D 1151",
    "id": "dareu-a980-pro-max"
  },
  "dareu-a950-air-togran": {
    "label": "达尔优 DAREU A950 AIR 鼠标",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1147",
        "wired_pid": ""
      },
      {
        "vid": "260D",
        "pid": "1169",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU A950 AIR 鼠标 260D 1147 260D 1169",
    "id": "dareu-a950-air-togran"
  },
  "dareu-togran-receiver-0037": {
    "label": "达尔优 DAREU 2.4G 接收器（260D:0037）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0037",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 2.4G 接收器（260D:0037） 260D 0037",
    "id": "dareu-togran-receiver-0037"
  },
  "dareu-togran-receiver-0211": {
    "label": "达尔优 DAREU 2.4G 接收器（260D:0211）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "dareu-togran",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "0211",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 2.4G 接收器（260D:0211） 260D 0211",
    "id": "dareu-togran-receiver-0211"
  },
  "langtu-t75": {
    "label": "狼途 LANGTU T75 键盘",
    "vendor": "狼途 Langtu",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-max-plus",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "A071",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "狼途 LANGTU T75 键盘 1A2C A071 1A2C 8FFF",
    "id": "langtu-t75"
  },
  "ajazz-ak108-v2": {
    "label": "黑爵 AJAZZ AK108 V2 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-max-plus",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "A143",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AK108 V2 键盘 1A2C A143 1A2C 8FFF",
    "id": "ajazz-ak108-v2"
  },
  "ajazz-ak820": {
    "label": "黑爵 AJAZZ AK820 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-max-plus",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "A128",
        "wired_pid": ""
      },
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AK820 键盘 1A2C A128 1A2C 8FFF",
    "id": "ajazz-ak820"
  },
  "ajazz-ak820-max": {
    "label": "黑爵 AJAZZ AK820 MAX 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "ajazz-ak820-max-plus",
    "known_ids": [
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
      },
      {
        "vid": "1A2C",
        "pid": "8FFF",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "黑爵 AJAZZ AK820 MAX 键盘 1A2C A206 1A2C A207 1A2C A208 1A2C 8FFF",
    "id": "ajazz-ak820-max"
  },
  "machenike-m7-pro": {
    "label": "机械师 MACHENIKE M7 Pro 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "shinetek-mouse",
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
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE M7 Pro 鼠标 1A2C 9015 1A2C 9016",
    "id": "machenike-m7-pro"
  },
  "machenike-m721": {
    "label": "机械师 MACHENIKE M721 鼠标",
    "vendor": "机械师 MACHENIKE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "shinetek-mouse",
    "known_ids": [
      {
        "vid": "1A2C",
        "pid": "9018",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "机械师 MACHENIKE M721 鼠标 1A2C 9018",
    "id": "machenike-m721"
  },
  "iqunix-itx-pro": {
    "label": "IQUNIX ITX Pro 耳机",
    "vendor": "IQUNIX",
    "icon": "headset",
    "link": "2.4G",
    "profile": "iqunix-itx-pro",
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
    "products": [],
    "keywords": "IQUNIX ITX Pro 耳机 3869 60EA 3869 771A",
    "id": "iqunix-itx-pro"
  },
  "iqunix-q101": {
    "label": "IQUNIX Q101 鼠标",
    "vendor": "IQUNIX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "atk-holtek",
    "known_ids": [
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
    "products": [],
    "keywords": "IQUNIX Q101 鼠标 3869 6CBE 3869 7D68",
    "id": "iqunix-q101"
  },
  "gravastar-mercury-v75-ultra": {
    "label": "GravaStar Mercury V75 Ultra 键盘",
    "vendor": "GravaStar",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rk-gcome",
    "known_ids": [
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
    "products": [],
    "keywords": "GravaStar Mercury V75 Ultra 键盘 19F5 FB8E 19F5 FB96 19F5 FB97 19F5 FB98",
    "id": "gravastar-mercury-v75-ultra"
  },
  "gravastar-s1": {
    "label": "GravaStar S1 鼠标",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gravastar-kc",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "FF1E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "GravaStar S1 鼠标 362D FF1E",
    "id": "gravastar-s1"
  },
  "gravastar-s1-pro": {
    "label": "GravaStar S1 Pro 鼠标",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gravastar-kc",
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
      }
    ],
    "products": [],
    "keywords": "GravaStar S1 Pro 鼠标 362D FF08 362D FF1A 362D FF1C",
    "id": "gravastar-s1-pro"
  },
  "gravastar-r1": {
    "label": "GravaStar R1 鼠标",
    "vendor": "GravaStar",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "gravastar-kc",
    "known_ids": [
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
    "products": [],
    "keywords": "GravaStar R1 鼠标 362D FF1B 362D FF1D",
    "id": "gravastar-r1"
  },
  "glorious-model-o2-pro-258a": {
    "label": "奥丁 Glorious Model O 2 PRO 4K/8K 鼠标",
    "vendor": "奥丁 Glorious",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "glorious-model-o2",
    "known_ids": [
      {
        "vid": "258A",
        "pid": "201B",
        "wired_pid": ""
      },
      {
        "vid": "258A",
        "pid": "2035",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "Glorious Model O 2 PRO 4K/8K 鼠标 258A 201B 258A 2035",
    "id": "glorious-model-o2-pro-258a"
  },
  "mchose-a7x-ultra": {
    "label": "迈从 MCHOSE A7X Ultra 鼠标",
    "vendor": "迈从 MCHOSE",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "mchose-inverted-ff01",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1009",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "迈从 MCHOSE A7X Ultra 鼠标 3837 1009",
    "id": "mchose-a7x-ultra"
  },
  "corsair-sabre-v3-pro": {
    "label": "海盗船 Corsair SABRE v3 PRO 鼠标",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-slipstream-v2",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B42",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "海盗船 Corsair SABRE v3 PRO 鼠标 1B1C 2B42",
    "id": "corsair-sabre-v3-pro"
  },
  "corsair-sabre-v3-pro-cable": {
    "label": "海盗船 Corsair SABRE v3 PRO 鼠标（有线）",
    "vendor": "海盗船 Corsair",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "corsair-slipstream-v2",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "2B43",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "海盗船 Corsair SABRE v3 PRO 鼠标（有线） 1B1C 2B43",
    "id": "corsair-sabre-v3-pro-cable"
  },
  "steelseries-rival3-wireless": {
    "label": "赛睿 SteelSeries Rival 3 Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-rival3-wireless",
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
    "products": [],
    "keywords": "赛睿 SteelSeries Rival 3 Wireless 鼠标 1038 1830 1872",
    "id": "steelseries-rival3-wireless"
  },
  "steelseries-rival650-wireless": {
    "label": "赛睿 SteelSeries Rival 650 Wireless 鼠标",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-rival650-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "1726",
        "wired_pid": "172B"
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Rival 650 Wireless 鼠标 1038 1726 172B",
    "id": "steelseries-rival650-wireless"
  },
  "delux-m800-pro": {
    "label": "多彩 DELUX M800 Pro 鼠标",
    "vendor": "多彩 DELUX",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "inphic-in9",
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
    "products": [],
    "keywords": "多彩 DELUX M800 Pro 鼠标 248A 5B2E 5B2F",
    "id": "delux-m800-pro"
  },
  "steelseries-arctis7-2018": {
    "label": "赛睿 SteelSeries Arctis 7 (2018) 耳机",
    "vendor": "赛睿 SteelSeries",
    "icon": "headset",
    "link": "2.4G",
    "profile": "steelseries-arctis7-2018",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "12AD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "赛睿 SteelSeries Arctis 7 (2018) 耳机 1038 12AD",
    "id": "steelseries-arctis7-2018"
  },
  "p12g-rongyuan-keyboard-374a-a272": {
    "label": "瓦尔基里 Valkyrie VK 87 Max V2 键盘",
    "vendor": "瓦尔基里 Valkyrie",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A272",
        "wired_pid": ""
      }
    ],
    "products": [
      "vk 87 max v2",
      "vk87 max v2",
      "vk87"
    ],
    "keywords": "瓦尔基里 Valkyrie VK 87 Max V2 键盘 瓦尔基里 Valkyrie 374A A272",
    "id": "p12g-rongyuan-keyboard-374a-a272"
  },
  "langtu-t87-2g4": {
    "label": "狼途 LANGTU T87 2.4G 键盘",
    "vendor": "狼途 Langtu",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "langtu-t87-2g4",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "products": [
      "langtu t87",
      "t87-2.4g"
    ],
    "keywords": "狼途 LANGTU T87 2.4G 键盘 狼途 Langtu 0C45 FEFE",
    "id": "langtu-t87-2g4"
  },
  "rapoo-vpr8-dock-145a": {
    "label": "雷柏 Rapoo VPR8 RT MASTER 底座（24AE:145A）",
    "vendor": "雷柏 Rapoo",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rapoo-vpr8-dock-passive",
    "known_ids": [
      {
        "vid": "24AE",
        "pid": "145A",
        "wired_pid": ""
      }
    ],
    "products": [
      "vpr8",
      "vpr8 rt master"
    ],
    "keywords": "雷柏 Rapoo VPR8 RT MASTER 底座 145A 鼠标 2.4G 底座",
    "id": "rapoo-vpr8-dock-145a"
  },
  "eweadn-8k-3554": {
    "label": "前行者 EWEADN S9 V2 Master 鼠标",
    "vendor": "前行者 EWEADN",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "scyrox-8k-eweadn-8k",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "F517",
        "wired_pid": ""
      }
    ],
    "products": [
      "eweadn 8k"
    ],
    "keywords": "前行者 EWEADN S9 V2 Master 鼠标 EWEADN 8K 鼠标 3554 F517 接收器 电压查表 s9 v2 master s9 pro v2 s9 ultra v2",
    "id": "eweadn-8k-3554"
  },
  "fl-esports-cmk98": {
    "label": "腹灵 FL-ESPORTS CMK98 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "fl-esports-kb-fb",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "cmk98"
    ],
    "keywords": "腹灵 FL-ESPORTS CMK98 键盘 05AC 024F 旧接收器"
  },
  "fl-esports-cmk98-pro": {
    "label": "腹灵 FL-ESPORTS CMK98 Pro 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "fl-esports-kb-fb",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "cmk98 pro"
    ],
    "keywords": "腹灵 FL-ESPORTS CMK98 Pro 键盘 05AC 024F"
  },
  "fl-esports-fl980-v2": {
    "label": "腹灵 FL-ESPORTS FL980 V2 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "fl-esports-kb-fb",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "fl980 v2"
    ],
    "keywords": "腹灵 FL-ESPORTS FL980 V2 键盘 05AC 024F"
  },
  "fl-esports-fl980-v2-pro": {
    "label": "腹灵 FL-ESPORTS FL980 V2 Pro 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "fl-esports-kb-fb",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "fl980 v2 pro"
    ],
    "keywords": "腹灵 FL-ESPORTS FL980 V2 Pro 键盘 05AC 024F"
  },
  "fl-esports-fl750": {
    "label": "腹灵 FL-ESPORTS FL750 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "fl-esports-kb-fb",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "fl750"
    ],
    "keywords": "腹灵 FL-ESPORTS FL750 键盘 05AC 024F"
  },
  "fl-esports-cmk75": {
    "label": "腹灵 FL-ESPORTS CMK75 键盘",
    "vendor": "腹灵 FL-ESPORTS",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4011",
        "wired_pid": ""
      }
    ],
    "products": [
      "cmk75"
    ],
    "keywords": "腹灵 FL-ESPORTS CMK75 键盘 3151 4011"
  },
  "lenovo-legion-m600": {
    "label": "联想拯救者 Legion M600 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m600",
    "known_ids": [
      {
        "vid": "17EF",
        "pid": "60E6",
        "wired_pid": "60E5"
      }
    ],
    "products": [
      "m600"
    ],
    "keywords": "联想拯救者 Lenovo Legion M600 鼠标 17EF 60E6 60E5"
  },
  "lenovo-legion-m600s": {
    "label": "联想拯救者 Legion M600s 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m600s",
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
      }
    ],
    "products": [
      "m600s"
    ],
    "keywords": "联想拯救者 Lenovo Legion M600s 鼠标 17EF 6135 6133 6140"
  },
  "lenovo-legion-m600s-qi": {
    "label": "联想拯救者 Legion M600s Qi 鼠标",
    "vendor": "联想 拯救者",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lenovo-legion-m600s",
    "known_ids": [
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
    "products": [
      "m600s qi"
    ],
    "keywords": "联想拯救者 Lenovo Legion M600s Qi 鼠标 17EF 6138 6136 6141"
  },
  "lingbao-m9": {
    "label": "凌豹 LEOBOG M9 鼠标",
    "vendor": "凌豹 LEOBOG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lingbao-m9-passive",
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
    "products": [
      "lingbao m9",
      "m9"
    ],
    "keywords": "凌豹 LEOBOG M9 鼠标 379A 0CF0 248A 5B4A 093A 522C"
  },
  "lingbao-m9-pro": {
    "label": "凌豹 LEOBOG M9 Pro 鼠标",
    "vendor": "凌豹 LEOBOG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lingbao-m9-passive",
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
    "products": [
      "lingbao m9 pro",
      "m9 pro"
    ],
    "keywords": "凌豹 LEOBOG M9 Pro 鼠标 379A 0CF0 248A 5B4A 093A 522C"
  },
  "zd-ultimate-legend": {
    "label": "致动 ZD 终极传奇 手柄",
    "vendor": "致动 ZD",
    "icon": "gamepad",
    "link": "USB",
    "profile": "zd-ultimate-legend",
    "known_ids": [
      {
        "vid": "413D",
        "pid": "2104",
        "wired_pid": ""
      }
    ],
    "products": [
      "ultimate legend",
      "终极传奇"
    ],
    "keywords": "致动 ZD 终极传奇 手柄 413D 2104"
  },
  "beitong-kp40a-batch": {
    "label": "北通 BETOP 鲲鹏 40 KP40 手柄（KP40A 批次）",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "beitong-kp40a",
    "known_ids": [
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
    "products": [
      "kp40"
    ],
    "keywords": "北通 BETOP 鲲鹏 40 KP40D KP40 KP40A 手柄 20BC 5154 5155 515D 515E 5169 516A"
  },
  "hecate-g2-max-standard": {
    "label": "漫步者 HECATE G2 MAX Standard 耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-headset-ff02",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A24A",
        "wired_pid": "A249"
      }
    ],
    "products": [
      "g2 max standard"
    ],
    "keywords": "漫步者 HECATE G2 MAX Standard 耳机 35BB A24A A249"
  },
  "hecate-gx07-ultra": {
    "label": "漫步者 HECATE GX07 ULTRA 真无线耳机",
    "vendor": "漫步者 HECATE",
    "icon": "headset",
    "link": "2.4G",
    "profile": "hecate-headset-ff02",
    "known_ids": [
      {
        "vid": "35BB",
        "pid": "A22F",
        "wired_pid": ""
      }
    ],
    "products": [
      "gx07"
    ],
    "keywords": "漫步者 HECATE GX07 ULTRA 真无线耳机 35BB A22F"
  },
  "inphic-in7-pro": {
    "label": "英菲克 Inphic IN7 Pro 鼠标",
    "vendor": "英菲克 Inphic",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "havit-dexp-ff0f",
    "known_ids": [
      {
        "vid": "32C2",
        "pid": "0027",
        "wired_pid": ""
      }
    ],
    "products": [
      "in7 pro",
      "in7"
    ],
    "keywords": "英菲克 Inphic IN7 Pro 鼠标 32C2 0027 HS6219"
  },
  "jamesdonkey-rsr5s": {
    "label": "贱驴 JamesDonkey RSR5S 鼠标",
    "vendor": "贱驴 JamesDonkey",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "jamesdonkey-rsr5s",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "D028",
        "wired_pid": "D204"
      }
    ],
    "products": [
      "rsr5s",
      "jamesdonkey"
    ],
    "keywords": "贱驴 JamesDonkey RSR5S 鼠标 362D D028 D204"
  },
  "razer-pro-click-mini": {
    "id": "razer-pro-click-mini",
    "label": "雷蛇 Razer Pro Click Mini 鼠标",
    "vendor": "雷蛇 Razer",
    "icon": "mouse",
    "link": "蓝牙",
    "profile": "razer-90b-feature",
    "known_ids": [
      {
        "vid": "1532",
        "pid": "009A",
        "wired_pid": ""
      },
      {
        "vid": "1532",
        "pid": "009B",
        "wired_pid": ""
      }
    ],
    "products": [
      "pro click mini"
    ],
    "keywords": "Razer 雷蛇 Pro Click Mini 鼠标 009A 009B"
  },
  "ajazz-ak966": {
    "id": "ajazz-ak966",
    "label": "黑爵 AJAZZ AK966 键盘",
    "vendor": "黑爵 AJAZZ",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "atk-v75x",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "5088",
        "wired_pid": "5055"
      }
    ],
    "products": [
      "ajazz ak966"
    ],
    "keywords": "AJAZZ 黑爵 AK966 键盘 320F 5088"
  },
  "yjx-a8a7-mouse": {
    "id": "yjx-a8a7-mouse",
    "label": "YJX / 黑爵 AJAZZ 无线鼠标（A8A7）",
    "vendor": "YJX / 黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "yjx-mouse-f0",
    "known_ids": [
      {
        "vid": "A8A7",
        "pid": "2213",
        "wired_pid": ""
      },
      {
        "vid": "A8A7",
        "pid": "2214",
        "wired_pid": ""
      },
      {
        "vid": "A8A7",
        "pid": "2218",
        "wired_pid": ""
      },
      {
        "vid": "A8A7",
        "pid": "2222",
        "wired_pid": ""
      },
      {
        "vid": "A8A7",
        "pid": "2224",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "YJX AJAZZ 黑爵 无线鼠标 A8A7 2213 2214 2218 2222 2224"
  },
  "xiberia-k03s-f016": {
    "id": "xiberia-k03s-f016",
    "label": "西伯利亚 XIBERIA K03S 耳机（36F9:F016）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F016",
        "wired_pid": ""
      }
    ],
    "products": [
      "xiberia k03s"
    ],
    "keywords": "XIBERIA 西伯利亚 K03S F016 耳机"
  },
  "xiberia-k06s": {
    "id": "xiberia-k06s",
    "label": "西伯利亚 XIBERIA K06S 无线耳机",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F002",
        "wired_pid": ""
      }
    ],
    "products": [
      "xiberia k06s wireless"
    ],
    "keywords": "XIBERIA 西伯利亚 K06S F002 耳机"
  },
  "xiberia-t10": {
    "id": "xiberia-t10",
    "label": "西伯利亚 XIBERIA T10 无线耳机",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F001",
        "wired_pid": ""
      }
    ],
    "products": [
      "xiberia t10 wireless"
    ],
    "keywords": "XIBERIA 西伯利亚 T10 F001 耳机"
  },
  "ajazz-aj199": {
    "id": "ajazz-aj199",
    "label": "黑爵 AJAZZ AJ199 鼠标",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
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
    "products": [
      "aj199"
    ],
    "identity_codes": [
      16385
    ],
    "keywords": "AJAZZ 黑爵 AJ199 鼠标 25A7 FA7B FA7C"
  },
  "fallen-pantera-pro": {
    "id": "fallen-pantera-pro",
    "label": "Fallen Pantera Pro 鼠标",
    "vendor": "Fallen",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-feature-17b",
    "known_ids": [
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
    "products": [
      "pantera"
    ],
    "identity_codes": [
      10754
    ],
    "keywords": "Fallen Pantera Pro 鼠标 25A7 FA7B FA7C"
  },
  "asus-rog-harpe-ii-ace-mini": {
    "id": "asus-rog-harpe-ii-ace-mini",
    "label": "华硕 ROG Harpe II Ace Mini 龙鳞 2 Ace Mini 鼠标",
    "vendor": "华硕 ROG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "asus-rog-speednova",
    "known_ids": [
      {
        "vid": "0B05",
        "pid": "1E32",
        "wired_pid": ""
      }
    ],
    "products": [
      "harpe ii ace mini"
    ],
    "keywords": "华硕 ROG Harpe II Ace Mini 龙鳞 2 Ace Mini 鼠标 0B05 1E32"
  },
  "mchose-g87-v3": {
    "id": "mchose-g87-v3",
    "label": "迈从 MCHOSE G87 V3 键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-qhw-0900-keyboard",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "1015",
        "wired_pid": ""
      }
    ],
    "products": [
      "g87 v3",
      "g87v3"
    ],
    "keywords": "迈从 MCHOSE G87 V3 键盘 G87V3 3837 1015 0x2029 0x202A",
    "identity_codes": [
      8233,
      8234
    ]
  },
  "mchose-g98-v3-wired": {
    "id": "mchose-g98-v3-wired",
    "label": "迈从 MCHOSE G98 V3 有线键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "有线",
    "profile": "mchose-qhw-wired",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "2025",
        "wired_pid": ""
      }
    ],
    "products": [
      "g98 v3",
      "g98v3"
    ],
    "keywords": "迈从 MCHOSE G98 V3 有线键盘 3837 2025"
  },
  "mchose-k87-v3-wired": {
    "id": "mchose-k87-v3-wired",
    "label": "迈从 MCHOSE K87 V3 有线键盘",
    "vendor": "迈从 MCHOSE",
    "icon": "keyboard",
    "link": "有线",
    "profile": "mchose-qhw-wired",
    "known_ids": [
      {
        "vid": "3837",
        "pid": "2023",
        "wired_pid": ""
      }
    ],
    "products": [
      "k87 v3",
      "k87v3"
    ],
    "keywords": "迈从 MCHOSE K87 V3 有线键盘 3837 2023"
  },
  "vgn-neon75-air": {
    "id": "vgn-neon75-air",
    "label": "VGN 霓虹 75 Air 键盘",
    "vendor": "VGN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-keyboard",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "2A05",
        "wired_pid": ""
      }
    ],
    "products": [
      "neon75"
    ],
    "keywords": "VGN 霓虹 75 Air 键盘 391D 2A05"
  },
  "ridlag-owl-x-8k": {
    "id": "ridlag-owl-x-8k",
    "label": "赴极 RIDLAG 猫头鹰 Owl X 8K 鼠标",
    "vendor": "赴极 RIDLAG",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "skn-qinglong",
    "known_ids": [
      {
        "vid": "362D",
        "pid": "FF09",
        "wired_pid": ""
      }
    ],
    "products": [
      "owl x"
    ],
    "keywords": "赴极 RIDLAG 猫头鹰 Owl X 8K 鼠标 362D FF09"
  },
  "keychron-m6-d060": {
    "id": "keychron-m6-d060",
    "label": "渴创 Keychron M6 鼠标（3434:D060）",
    "vendor": "渴创 Keychron",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "keychron-link-km",
    "known_ids": [
      {
        "vid": "3434",
        "pid": "D060",
        "wired_pid": ""
      }
    ],
    "products": [
      "keychron m6"
    ],
    "keywords": "渴创 Keychron M6 鼠标 3434 D060"
  },
  "xiberia-s21gs-f039": {
    "id": "xiberia-s21gs-f039",
    "label": "西伯利亚 XIBERIA S21GS 耳机（36F9:F039）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F039",
        "wired_pid": ""
      }
    ],
    "products": [
      "s21gs"
    ],
    "keywords": "西伯利亚 XIBERIA S21GS 耳机 36F9 F039"
  },
  "xiberia-k03s-actions": {
    "id": "xiberia-k03s-actions",
    "label": "西伯利亚 XIBERIA K03S 耳机（36F9:C009）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "C009",
        "wired_pid": ""
      }
    ],
    "products": [
      "xiberia k03s"
    ],
    "keywords": "西伯利亚 XIBERIA K03S 耳机 C009 Actions"
  },
  "xiberia-t7-gt-f009": {
    "id": "xiberia-t7-gt-f009",
    "label": "西伯利亚 XIBERIA CROCIRIS T7 GT 耳机（36F9:F009）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F009",
        "wired_pid": ""
      }
    ],
    "products": [
      "crociris t7 gt"
    ],
    "keywords": "西伯利亚 XIBERIA CROCIRIS T7 GT 耳机 36F9 F009"
  },
  "xiberia-k03s-v2-pro": {
    "id": "xiberia-k03s-v2-pro",
    "label": "西伯利亚 XIBERIA K03S V2 PRO 耳机（36F9:F027）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "36F9",
        "pid": "F027",
        "wired_pid": ""
      }
    ],
    "products": [
      "k03s v2 pro"
    ],
    "keywords": "西伯利亚 XIBERIA K03S V2 PRO 耳机 36F9 F027"
  },
  "xiberia-k03s-10d6-4801": {
    "id": "xiberia-k03s-10d6-4801",
    "label": "西伯利亚 XIBERIA K03S 耳机（10D6:4801）",
    "vendor": "西伯利亚 XIBERIA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "xiberia-t7",
    "known_ids": [
      {
        "vid": "10D6",
        "pid": "4801",
        "wired_pid": ""
      }
    ],
    "products": [
      "xiberia k03s"
    ],
    "keywords": "西伯利亚 XIBERIA K03S 耳机 10D6 4801"
  },
  "aula-v9-pro-plus": {
    "id": "aula-v9-pro-plus",
    "label": "狼蛛 AULA V9 Pro+ 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "aula-v9pro-plus",
    "known_ids": [
      {
        "vid": "320F",
        "pid": "22BA",
        "wired_pid": ""
      }
    ],
    "products": [
      "v9pro+",
      "v9 pro+"
    ],
    "keywords": "狼蛛 AULA V9 Pro+ 鼠标 320F 22BA"
  },
  "aula-f99-max": {
    "id": "aula-f99-max",
    "label": "狼蛛 AULA F99 MAX 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-f99-max",
    "known_ids": [
      {
        "vid": "05AC",
        "pid": "024F",
        "wired_pid": ""
      }
    ],
    "products": [
      "f99 max"
    ],
    "keywords": "狼蛛 AULA F99 MAX 键盘 05AC 024F F99 MAX Dongle"
  },
  "aula-f87-pro-v2d": {
    "id": "aula-f87-pro-v2d",
    "label": "狼蛛 AULA F87 Pro V2D 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "sonix-f87-prov2d",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "FEFE",
        "wired_pid": ""
      }
    ],
    "products": [
      "f87prov2d",
      "f87 pro v2d"
    ],
    "keywords": "狼蛛 AULA F87 Pro V2D 键盘 0C45 FEFE F87ProV2D Dongle"
  },
  "aula-sc580-evo": {
    "id": "aula-sc580-evo",
    "label": "狼蛛 AULA SC580 EVO 鼠标",
    "vendor": "狼蛛 AULA",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "langtu-m8led",
    "known_ids": [
      {
        "vid": "B6A4",
        "pid": "40C1",
        "wired_pid": ""
      }
    ],
    "products": [
      "sc580 evo",
      "sc580"
    ],
    "keywords": "狼蛛 AULA SC580 EVO 鼠标 B6A4 40C1"
  },
  "steelseries-aerox-3-gen1": {
    "id": "steelseries-aerox-3-gen1",
    "label": "赛睿 SteelSeries Aerox 3 Wireless 鼠标（一代 1038:183A）",
    "vendor": "赛睿 SteelSeries",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "steelseries-aerox-wireless",
    "known_ids": [
      {
        "vid": "1038",
        "pid": "183A",
        "wired_pid": ""
      }
    ],
    "products": [
      "aerox 3"
    ],
    "keywords": "赛睿 SteelSeries Aerox 3 Wireless 一代 1038 183A"
  },
  "veekos-shine60": {
    "id": "veekos-shine60",
    "label": "Veekos 闪 Shine 60 2.4G 键盘",
    "vendor": "Veekos",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-5026",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5026",
        "wired_pid": ""
      }
    ],
    "products": [
      "veekos shine 60"
    ],
    "keywords": "Veekos 闪 Shine 60 2.4G 键盘 3151 5026"
  },
  "rongyuan-5026-generic": {
    "id": "rongyuan-5026-generic",
    "label": "容源 Rongyuan 2.4G 键盘（3151:5026）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-5026",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5026",
        "wired_pid": ""
      }
    ],
    "products": [
      "2.4g",
      "rongyuan"
    ],
    "keywords": "容源 Rongyuan 2.4G 键盘 3151 5026"
  },
  "rongyuan-ext-3151-4007": {
    "id": "rongyuan-ext-3151-4007",
    "label": "容源 Rongyuan 2.4G 接收器（3151:4007）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "4007",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:4007）"
  },
  "rongyuan-ext-3151-5029": {
    "id": "rongyuan-ext-3151-5029",
    "label": "艾石头 IROK MG68 ACE 键盘（3151:5029）",
    "vendor": "艾石头 IROK",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5029",
        "wired_pid": ""
      }
    ],
    "products": [
      "irok",
      "mg68"
    ],
    "keywords": "艾石头 IROK MG68 ACE 键盘（3151:5029）"
  },
  "rongyuan-ext-3151-502d": {
    "id": "rongyuan-ext-3151-502d",
    "label": "魔极客 MonsGeek 2.4G 键盘（3151:502D）",
    "vendor": "魔极客 MonsGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "502D",
        "wired_pid": ""
      }
    ],
    "products": [
      "monsgeek"
    ],
    "keywords": "魔极客 MonsGeek 2.4G 键盘（3151:502D）"
  },
  "rongyuan-ext-3151-5045": {
    "id": "rongyuan-ext-3151-5045",
    "label": "容源 Rongyuan 2.4G 无线鼠标（3151:5045）",
    "vendor": "容源 Rongyuan",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5045",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 无线鼠标（3151:5045）"
  },
  "rongyuan-ext-3151-504e": {
    "id": "rongyuan-ext-3151-504e",
    "label": "容源 Rongyuan 2.4G 接收器（3151:504E）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "504E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:504E）"
  },
  "rongyuan-ext-3151-5050": {
    "id": "rongyuan-ext-3151-5050",
    "label": "容源 Rongyuan 2.4G 接收器（3151:5050）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5050",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:5050）"
  },
  "rongyuan-ext-3151-5052": {
    "id": "rongyuan-ext-3151-5052",
    "label": "容源 Rongyuan 2.4G 接收器（3151:5052）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5052",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:5052）"
  },
  "rongyuan-ext-3151-505a": {
    "id": "rongyuan-ext-3151-505a",
    "label": "容源 Rongyuan 2.4G 接收器（3151:505A）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "505A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:505A）"
  },
  "rongyuan-ext-3151-5072": {
    "id": "rongyuan-ext-3151-5072",
    "label": "容源 Rongyuan 2.4G 接收器（3151:5072）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "3151",
        "pid": "5072",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（3151:5072）"
  },
  "rongyuan-ext-342d-e3e0": {
    "id": "rongyuan-ext-342d-e3e0",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E0）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E0",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E0）"
  },
  "rongyuan-ext-342d-e3e1": {
    "id": "rongyuan-ext-342d-e3e1",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E1）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E1",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E1）"
  },
  "rongyuan-ext-342d-e3e2": {
    "id": "rongyuan-ext-342d-e3e2",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E2）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E2",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E2）"
  },
  "rongyuan-ext-342d-e3e6": {
    "id": "rongyuan-ext-342d-e3e6",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E6）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E6）"
  },
  "rongyuan-ext-342d-e3e7": {
    "id": "rongyuan-ext-342d-e3e7",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E7）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E7）"
  },
  "rongyuan-ext-342d-e3e8": {
    "id": "rongyuan-ext-342d-e3e8",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3E8）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3E8",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3E8）"
  },
  "rongyuan-ext-342d-e3f5": {
    "id": "rongyuan-ext-342d-e3f5",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3F5）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3F5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3F5）"
  },
  "rongyuan-ext-342d-e3f6": {
    "id": "rongyuan-ext-342d-e3f6",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3F6）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3F6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3F6）"
  },
  "rongyuan-ext-342d-e3f7": {
    "id": "rongyuan-ext-342d-e3f7",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3F7）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3F7",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3F7）"
  },
  "rongyuan-ext-342d-e3fb": {
    "id": "rongyuan-ext-342d-e3fb",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3FB）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3FB",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3FB）"
  },
  "rongyuan-ext-342d-e3fc": {
    "id": "rongyuan-ext-342d-e3fc",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3FC）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3FC",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3FC）"
  },
  "rongyuan-ext-342d-e3fd": {
    "id": "rongyuan-ext-342d-e3fd",
    "label": "容源 Rongyuan 2.4G 接收器（342D:E3FD）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "342D",
        "pid": "E3FD",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（342D:E3FD）"
  },
  "rongyuan-ext-374a-a205": {
    "id": "rongyuan-ext-374a-a205",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A205）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A205",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A205）"
  },
  "rongyuan-ext-374a-a217": {
    "id": "rongyuan-ext-374a-a217",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A217）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A217",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A217）"
  },
  "rongyuan-ext-374a-a220": {
    "id": "rongyuan-ext-374a-a220",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A220）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A220",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A220）"
  },
  "rongyuan-ext-374a-a223": {
    "id": "rongyuan-ext-374a-a223",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A223）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A223",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A223）"
  },
  "rongyuan-ext-374a-a226": {
    "id": "rongyuan-ext-374a-a226",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A226）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A226",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A226）"
  },
  "rongyuan-ext-374a-a229": {
    "id": "rongyuan-ext-374a-a229",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A229）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A229",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A229）"
  },
  "rongyuan-ext-374a-a234": {
    "id": "rongyuan-ext-374a-a234",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A234）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A234",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A234）"
  },
  "rongyuan-ext-374a-a237": {
    "id": "rongyuan-ext-374a-a237",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A237）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A237",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A237）"
  },
  "rongyuan-ext-374a-a251": {
    "id": "rongyuan-ext-374a-a251",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A251）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A251",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A251）"
  },
  "rongyuan-ext-374a-a263": {
    "id": "rongyuan-ext-374a-a263",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A263）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A263",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A263）"
  },
  "rongyuan-ext-374a-a268": {
    "id": "rongyuan-ext-374a-a268",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A268）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A268",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A268）"
  },
  "rongyuan-ext-374a-a311": {
    "id": "rongyuan-ext-374a-a311",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A311）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A311",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A311）"
  },
  "rongyuan-ext-374a-a314": {
    "id": "rongyuan-ext-374a-a314",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A314）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A314",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A314）"
  },
  "rongyuan-ext-374a-a319": {
    "id": "rongyuan-ext-374a-a319",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A319）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A319",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A319）"
  },
  "rongyuan-ext-374a-a355": {
    "id": "rongyuan-ext-374a-a355",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A355）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A355",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A355）"
  },
  "rongyuan-ext-374a-a364": {
    "id": "rongyuan-ext-374a-a364",
    "label": "容源 Rongyuan 2.4G 接收器（374A:A364）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "374A",
        "pid": "A364",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（374A:A364）"
  },
  "rongyuan-ext-38ee-0000": {
    "id": "rongyuan-ext-38ee-0000",
    "label": "容源 Rongyuan 2.4G 接收器（38EE:0000）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "0000",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（38EE:0000）"
  },
  "rongyuan-ext-38ee-0002": {
    "id": "rongyuan-ext-38ee-0002",
    "label": "容源 Rongyuan 2.4G 接收器（38EE:0002）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "0002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（38EE:0002）"
  },
  "rongyuan-ext-38ee-0004": {
    "id": "rongyuan-ext-38ee-0004",
    "label": "容源 Rongyuan 2.4G 接收器（38EE:0004）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "0004",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（38EE:0004）"
  },
  "rongyuan-ext-38ee-0039": {
    "id": "rongyuan-ext-38ee-0039",
    "label": "容源 Rongyuan 2.4G 接收器（38EE:0039）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "38EE",
        "pid": "0039",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（38EE:0039）"
  },
  "rongyuan-ext-347a-a302": {
    "id": "rongyuan-ext-347a-a302",
    "label": "容源 Rongyuan 2.4G 接收器（347A:A302）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "347A",
        "pid": "A302",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（347A:A302）"
  },
  "rongyuan-ext-347a-a305": {
    "id": "rongyuan-ext-347a-a305",
    "label": "容源 Rongyuan 2.4G 接收器（347A:A305）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "347A",
        "pid": "A305",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（347A:A305）"
  },
  "rongyuan-ext-379a-1804": {
    "id": "rongyuan-ext-379a-1804",
    "label": "容源 Rongyuan 2.4G 接收器（379A:1804）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "1804",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（379A:1804）"
  },
  "rongyuan-ext-379a-1807": {
    "id": "rongyuan-ext-379a-1807",
    "label": "容源 Rongyuan 2.4G 接收器（379A:1807）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "379A",
        "pid": "1807",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（379A:1807）"
  },
  "rongyuan-ext-38a9-0002": {
    "id": "rongyuan-ext-38a9-0002",
    "label": "容源 Rongyuan 2.4G 接收器（38A9:0002）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "38A9",
        "pid": "0002",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（38A9:0002）"
  },
  "rongyuan-ext-25aa-2008": {
    "id": "rongyuan-ext-25aa-2008",
    "label": "容源 Rongyuan 2.4G 接收器（25AA:2008）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "2008",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（25AA:2008）"
  },
  "rongyuan-ext-25aa-4008": {
    "id": "rongyuan-ext-25aa-4008",
    "label": "容源 Rongyuan 2.4G 接收器（25AA:4008）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "4008",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（25AA:4008）"
  },
  "rongyuan-ext-25aa-4018": {
    "id": "rongyuan-ext-25aa-4018",
    "label": "容源 Rongyuan 2.4G 接收器（25AA:4018）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "25AA",
        "pid": "4018",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（25AA:4018）"
  },
  "rongyuan-ext-0db0-197e": {
    "id": "rongyuan-ext-0db0-197e",
    "label": "容源 Rongyuan 2.4G 接收器（0DB0:197E）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "197E",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（0DB0:197E）"
  },
  "rongyuan-ext-0db0-8e9a": {
    "id": "rongyuan-ext-0db0-8e9a",
    "label": "容源 Rongyuan 2.4G 接收器（0DB0:8E9A）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "0DB0",
        "pid": "8E9A",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（0DB0:8E9A）"
  },
  "rongyuan-ext-145f-0376": {
    "id": "rongyuan-ext-145f-0376",
    "label": "容源 Rongyuan 2.4G 接收器（145F:0376）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "0376",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（145F:0376）"
  },
  "rongyuan-ext-145f-038d": {
    "id": "rongyuan-ext-145f-038d",
    "label": "容源 Rongyuan 2.4G 接收器（145F:038D）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "038D",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（145F:038D）"
  },
  "rongyuan-ext-145f-03b5": {
    "id": "rongyuan-ext-145f-03b5",
    "label": "容源 Rongyuan 2.4G 接收器（145F:03B5）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "03B5",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（145F:03B5）"
  },
  "rongyuan-ext-145f-03b6": {
    "id": "rongyuan-ext-145f-03b6",
    "label": "容源 Rongyuan 2.4G 接收器（145F:03B6）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "145F",
        "pid": "03B6",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（145F:03B6）"
  },
  "rongyuan-ext-14a5-c045": {
    "id": "rongyuan-ext-14a5-c045",
    "label": "容源 Rongyuan 2.4G 接收器（14A5:C045）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "14A5",
        "pid": "C045",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（14A5:C045）"
  },
  "rongyuan-ext-046a-012f": {
    "id": "rongyuan-ext-046a-012f",
    "label": "容源 Rongyuan 2.4G 接收器（046A:012F）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "012F",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（046A:012F）"
  },
  "rongyuan-ext-391d-1a34": {
    "id": "rongyuan-ext-391d-1a34",
    "label": "容源 Rongyuan 2.4G 接收器（391D:1A34）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "1A34",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（391D:1A34）"
  },
  "rongyuan-ext-391d-2017": {
    "id": "rongyuan-ext-391d-2017",
    "label": "容源 Rongyuan 2.4G 接收器（391D:2017）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "391D",
        "pid": "2017",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（391D:2017）"
  },
  "rongyuan-ext-39ab-7000": {
    "id": "rongyuan-ext-39ab-7000",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7000）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7000",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7000）"
  },
  "rongyuan-ext-39ab-7003": {
    "id": "rongyuan-ext-39ab-7003",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7003）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7003",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7003）"
  },
  "rongyuan-ext-39ab-7004": {
    "id": "rongyuan-ext-39ab-7004",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7004）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7004",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7004）"
  },
  "rongyuan-ext-39ab-7005": {
    "id": "rongyuan-ext-39ab-7005",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7005）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7005",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7005）"
  },
  "rongyuan-ext-39ab-7006": {
    "id": "rongyuan-ext-39ab-7006",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7006）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7006",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7006）"
  },
  "rongyuan-ext-39ab-7007": {
    "id": "rongyuan-ext-39ab-7007",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7007）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7007",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7007）"
  },
  "rongyuan-ext-39ab-7008": {
    "id": "rongyuan-ext-39ab-7008",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7008）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7008",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7008）"
  },
  "rongyuan-ext-39ab-7009": {
    "id": "rongyuan-ext-39ab-7009",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:7009）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "7009",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:7009）"
  },
  "rongyuan-ext-39ab-9019": {
    "id": "rongyuan-ext-39ab-9019",
    "label": "容源 Rongyuan 2.4G 接收器（39AB:9019）",
    "vendor": "容源 Rongyuan",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "rongyuan-ext",
    "known_ids": [
      {
        "vid": "39AB",
        "pid": "9019",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "容源 Rongyuan 2.4G 接收器（39AB:9019）"
  },
  "p12-260d-1135": {
    "id": "p12-260d-1135",
    "label": "达尔优 DAREU 无线鼠标（1135 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1135",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1135 接收器"
  },
  "p12-260d-1163": {
    "id": "p12-260d-1163",
    "label": "达尔优 DAREU 无线鼠标（1163 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1163",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1163 接收器"
  },
  "p12-260d-1238": {
    "id": "p12-260d-1238",
    "label": "达尔优 DAREU 无线鼠标（1238 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1238",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1238 接收器"
  },
  "p12-260d-1246": {
    "id": "p12-260d-1246",
    "label": "达尔优 DAREU 无线鼠标（1246 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1246",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1246 接收器"
  },
  "p12-260d-1258": {
    "id": "p12-260d-1258",
    "label": "达尔优 DAREU 无线鼠标（1258 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1258",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1258 接收器"
  },
  "p12-260d-1333": {
    "id": "p12-260d-1333",
    "label": "达尔优 DAREU 无线鼠标（1333 接收器）",
    "vendor": "达尔优 DAREU",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "compx-report8",
    "known_ids": [
      {
        "vid": "260D",
        "pid": "1333",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "达尔优 DAREU 无线鼠标 1333 接收器"
  },
  "corsair-k63-wireless": {
    "id": "corsair-k63-wireless",
    "label": "海盗船 Corsair K63 Wireless 键盘",
    "vendor": "海盗船 Corsair",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "corsair-nxp",
    "known_ids": [
      {
        "vid": "1B1C",
        "pid": "1B50",
        "wired_pid": ""
      }
    ],
    "products": [
      "k63 wireless",
      "k63"
    ],
    "keywords": "Corsair 海盗船 K63 Wireless 键盘 1B1C 1B50"
  },
  "ajazz-aj179-v2-5c2f": {
    "id": "ajazz-aj179-v2-5c2f",
    "label": "黑爵 AJAZZ AJ179 V2 鼠标（249A:5C2F）",
    "vendor": "黑爵 AJAZZ",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "ajazz-5c2f",
    "known_ids": [
      {
        "vid": "249A",
        "pid": "5C2F",
        "wired_pid": ""
      }
    ],
    "products": [
      "aj179 v2"
    ],
    "keywords": "AJAZZ 黑爵 AJ179 V2 249A 5C2F 鼠标"
  },
  "aula-a700": {
    "id": "aula-a700",
    "label": "狼蛛 AULA A700 耳机",
    "vendor": "狼蛛 AULA",
    "icon": "headset",
    "link": "2.4G",
    "profile": "aula-a700",
    "known_ids": [
      {
        "vid": "38A6",
        "pid": "001F",
        "wired_pid": ""
      }
    ],
    "products": [
      "a700"
    ],
    "keywords": "AULA 狼蛛 A700 耳机 38A6 001F"
  },
  "misiom-aries-pro": {
    "id": "misiom-aries-pro",
    "label": "Misiom Aries Pro 耳机",
    "vendor": "Misiom",
    "icon": "headset",
    "link": "2.4G",
    "profile": "misiom-aries-pro",
    "known_ids": [
      {
        "vid": "39A5",
        "pid": "3D21",
        "wired_pid": ""
      }
    ],
    "products": [
      "aries pro"
    ],
    "keywords": "Misiom Aries Pro 耳机 39A5 3D21"
  },
  "vgn-v98pro-v4": {
    "id": "vgn-v98pro-v4",
    "label": "VGN V98Pro V4 键盘",
    "vendor": "VGN",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "vgn-v98pro-v4",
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
    "products": [
      "v98pro v4",
      "v98 pro v4"
    ],
    "keywords": "VGN V98Pro V4 键盘 2.4G 391D 2A03 2A04 2A0A"
  },
  "aula-mini60he-cable": {
    "id": "aula-mini60he-cable",
    "label": "狼蛛 AULA MINI60 HE 键盘（有线）",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "USB",
    "profile": "aula-mini60he-cable",
    "known_ids": [
      {
        "vid": "0C45",
        "pid": "8032",
        "wired_pid": ""
      }
    ],
    "products": [
      "mini60 he",
      "mini60he"
    ],
    "keywords": "AULA 狼蛛 MINI60 HE 键盘 有线 0C45 8032"
  },
  "cherry-xtrfy-k63w-pro": {
    "id": "cherry-xtrfy-k63w-pro",
    "label": "樱桃 CHERRY XTRFY K63W Pro 键盘",
    "vendor": "樱桃 CHERRY",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "cherry-xtrfy-k63w",
    "known_ids": [
      {
        "vid": "046A",
        "pid": "0144",
        "wired_pid": "0142"
      }
    ],
    "products": [
      "k63w",
      "xtrfy k63w"
    ],
    "keywords": "CHERRY 樱桃 XTRFY K63W Pro 键盘 046A 0144 0142"
  },
  "aula-f99-nonpro": {
    "label": "狼蛛 AULA F99 普通版 键盘",
    "vendor": "狼蛛 AULA",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "aula-f99-nonpro",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [],
    "keywords": "AULA F99 非 Pro 狼蛛 键盘 0x00A4 164",
    "model_code": 164,
    "id": "aula-f99-nonpro"
  },
  "melgeek-made90-pw": {
    "label": "蜜氪 MelGeek MADE90 PW 键盘",
    "vendor": "蜜氪 MelGeek",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "melgeek-made90-pw",
    "known_ids": [
      {
        "vid": "3854",
        "pid": "0303",
        "wired_pid": ""
      }
    ],
    "products": [
      "made90 pw",
      "made90"
    ],
    "keywords": "蜜氪 MelGeek MADE90 PW 3854 0303 键盘",
    "id": "melgeek-made90-pw"
  },
  "gamepower-ultima": {
    "label": "GamePower ULTIMA 耳机",
    "vendor": "GamePower",
    "icon": "headset",
    "link": "2.4G",
    "profile": "gamepower-ultima",
    "known_ids": [
      {
        "vid": "0600",
        "pid": "036C",
        "wired_pid": ""
      }
    ],
    "products": [
      "ultima"
    ],
    "keywords": "GamePower ULTIMA 0600 036C 耳机",
    "id": "gamepower-ultima"
  },
  "g-wolves-fenrir-pro-8k-wired": {
    "label": "游狼 G-Wolves Fenrir Pro 8K Wireless Mouse-RS 鼠标（有线）",
    "vendor": "游狼 G-Wolves",
    "icon": "mouse",
    "link": "USB",
    "profile": "g-wolves-3619-wired",
    "known_ids": [
      {
        "vid": "33E4",
        "pid": "3619",
        "wired_pid": ""
      }
    ],
    "products": [
      "fenrir pro 8k",
      "fenrir pro"
    ],
    "keywords": "G-Wolves 游狼 Fenrir Pro 8K 3619 有线 鼠标",
    "id": "g-wolves-fenrir-pro-8k-wired"
  },
  "betop-kp20-eb": {
    "label": "北通 BETOP 鲲鹏 20 EB 手柄",
    "vendor": "北通 BETOP",
    "icon": "gamepad",
    "link": "2.4G",
    "profile": "betop-kp20-eb",
    "known_ids": [
      {
        "vid": "20BC",
        "pid": "5191",
        "wired_pid": ""
      }
    ],
    "products": [
      "kp20 eb",
      "kp20eb"
    ],
    "keywords": "BETOP 北通 鲲鹏 20 EB KP20EB 5191 手柄",
    "id": "betop-kp20-eb"
  },
  "lunafury-type33evo": {
    "label": "Lunafury TYPE33EVO 鼠标",
    "vendor": "Lunafury",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "lunafury-type33evo",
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
    "products": [
      "type33",
      "lunafury"
    ],
    "keywords": "Lunafury TYPE33EVO TYPE33 373E 0054 0084 鼠标",
    "id": "lunafury-type33evo"
  },
  "pwnage-stormbreaker-v2": {
    "label": "PWNage StormBreaker V2 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "2001",
        "wired_pid": "2002"
      }
    ],
    "products": [
      "stormbreaker v2"
    ],
    "keywords": "PWNage StormBreaker V2 鼠标 3662 2001 2002",
    "id": "pwnage-stormbreaker-v2"
  },
  "pwnage-stormbreaker-v3": {
    "label": "PWNage StormBreaker V3 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "2007",
        "wired_pid": "2008"
      }
    ],
    "products": [
      "stormbreaker v3"
    ],
    "keywords": "PWNage StormBreaker V3 鼠标 3662 2007 2008",
    "id": "pwnage-stormbreaker-v3"
  },
  "pwnage-vanta": {
    "label": "PWNage Vanta 鼠标",
    "vendor": "PWNage",
    "icon": "mouse",
    "link": "2.4G",
    "profile": "feature-0x83-generic",
    "known_ids": [
      {
        "vid": "3662",
        "pid": "200A",
        "wired_pid": "200B"
      }
    ],
    "products": [
      "vanta"
    ],
    "keywords": "PWNage Vanta 鼠标 3662 200A 200B",
    "id": "pwnage-vanta"
  },
  "skullcandy-crusher-plyr-720x": {
    "label": "骷髅头 Skullcandy Crusher PLYR 720X 耳机",
    "vendor": "骷髅头 Skullcandy",
    "icon": "headset",
    "link": "2.4G",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "34F0",
        "pid": "5320",
        "wired_pid": ""
      }
    ],
    "products": [
      "720x",
      "crusher"
    ],
    "keywords": "Skullcandy Crusher PLYR 720X 5320 骷髅头",
    "id": "skullcandy-crusher-plyr-720x"
  },
  "skullcandy-slyr-xbox": {
    "label": "骷髅头 Skullcandy SLYR Xbox 耳机",
    "vendor": "骷髅头 Skullcandy",
    "icon": "headset",
    "link": "2.4G",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "34F0",
        "pid": "3221",
        "wired_pid": ""
      }
    ],
    "products": [
      "slyr"
    ],
    "keywords": "Skullcandy SLYR Xbox 3221 骷髅头",
    "id": "skullcandy-slyr-xbox"
  },
  "skullcandy-slyr-ps": {
    "label": "骷髅头 Skullcandy SLYR PS 耳机",
    "vendor": "骷髅头 Skullcandy",
    "icon": "headset",
    "link": "2.4G",
    "profile": "audeze-maxwell",
    "known_ids": [
      {
        "vid": "34F0",
        "pid": "3223",
        "wired_pid": ""
      }
    ],
    "products": [
      "slyr"
    ],
    "keywords": "Skullcandy SLYR PS 3223 骷髅头",
    "id": "skullcandy-slyr-ps"
  },
  "vxe-v87": {
    "label": "威界 VXE V87 2.4G 键盘",
    "vendor": "威界 VXE",
    "icon": "keyboard",
    "link": "2.4G",
    "profile": "mchose-kb",
    "known_ids": [
      {
        "vid": "3554",
        "pid": "FA09",
        "wired_pid": ""
      }
    ],
    "products": [
      "vxe v87 2.4g dongle",
      "vxe v87"
    ],
    "keywords": "威界 VXE V87 2.4G dongle 3554 FA09 键盘",
    "id": "vxe-v87"
  }
}
"#;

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
    model.wired_vid = normalize_id(&model.wired_vid);
    model.wired_match = model.wired_match.trim().to_string();
    model.wireless_vid = normalize_id(&model.wireless_vid);
    model.wireless_pid = normalize_id(&model.wireless_pid);
    model.bt_match = model.bt_match.trim().to_string();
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
        identity_codes: Vec::new(),
        products: Vec::new(),
        keywords: profile.keywords.clone(),
        wired_vid: String::new(),
        wired_match: String::new(),
        wireless_vid: String::new(),
        wireless_pid: String::new(),
        bt_match: String::new(),
    }
}

/// 载入显式型号 + 协议表里没有显式条目的自动型号。
pub fn load(profiles: &HashMap<String, Profile>) -> HashMap<String, Model> {
    static EXPLICIT: OnceLock<(HashMap<String, Model>, HashSet<String>)> = OnceLock::new();
    let (explicit, covered) = EXPLICIT.get_or_init(|| {
        let mut raw: HashMap<String, Model> = HashMap::new();
        for text in [MODELS_JSON, COMMUNITY_MODELS_JSON] {
            if let Ok(map) = serde_json::from_str::<HashMap<String, Model>>(text) {
                raw.extend(map);
            }
        }
        let mut models = HashMap::new();
        let mut covered = HashSet::new();
        for (id, mut model) in raw {
            model.id = id;
            if let Some(model) = normalize_model(model) {
                covered.insert(model.profile.clone());
                models.insert(model.id.clone(), model);
            }
        }
        (models, covered)
    });
    let mut models = explicit.clone();
    for profile in profiles.values() {
        if covered.contains(&profile.id) || profile.known_ids.is_empty() {
            continue;
        }
        let model = synthetic(profile);
        models.entry(model.id.clone()).or_insert(model);
    }
    models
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
    let pids = super::candidate_pids(pid, wired_pid);
    let mut exact: Vec<&Model> = table
        .values()
        .filter(|model| {
            model.known_ids.iter().any(|known| {
                known.vid == vid
                    && ((!known.pid.is_empty() && pids.contains(&known.pid))
                        || (!known.wired_pid.is_empty() && pids.contains(&known.wired_pid)))
            })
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
            .filter(|model| model.matches_identity(code))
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
            ("lamzu-inca", "37B0", "000F"),
            ("lamzu-inca", "37B0", "0010"),
            ("mchose-a7-v3-pro", "3837", "1014"),
            ("mchose-g98-v3", "3837", "1015"),
            ("mchose-k87-v3", "3837", "1015"),
            ("mchose-g87-v2", "3837", "3033"),
            ("mchose-v9-turbo-plus", "291D", "385D"),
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
    fn issue_device_models_claim_their_pids_and_candidates() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, profile, vid, pid) in [
            ("vgn-v98-pro", "vgn-v98-kb", "320F", "5088"),
            ("wob-wave75", "rainy75-keyboard", "320F", "5088"),
            ("mchose-g87-v2-1k", "mchose-kb", "3837", "201B"),
            ("mchose-g98-v2", "mchose-kb-ff04", "41E4", "2004"),
            ("eweadn-x87", "eweadn-x87", "0C45", "FEFE"),
            ("eweadn-x87-pro", "eweadn-x87", "0C45", "FEFE"),
            ("xiberia-k03s", "xiberia-k03s", "36F9", "C001"),
            ("wob-zen65", "zen65-wobhub", "36B0", "3025"),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, profile, "{id}");
            assert!(model.known_ids.iter().any(|known| known.vid == vid && known.pid == pid), "{id} 应认领 {vid}:{pid}");
        }
        let candidates = for_ids("320F", "5088", "", &models);
        assert!(candidates.iter().any(|model| model.id == "rainy75-keyboard"));
        assert!(candidates.iter().any(|model| model.id == "vgn-v98-pro"));
        assert!(candidates.iter().any(|model| model.id == "wob-wave75"));
        let picked = pick("320F", "5088", "", None, "VGN V98 Pro Keyboard", &models);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("vgn-v98-pro"));
        let picked = pick("0C45", "FEFE", "", None, "EWEADN X87 Pro", &models);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("eweadn-x87-pro"));
    }

    #[test]
    fn nuphy_u1_dongle_picks_air65_v3_or_node_100_by_product() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        assert_eq!(models["nuphy-air65-v3"].profile, "nuphy-io");
        let air65 = pick("19F5", "2620", "", None, "Air65 V3 Dongle", &models);
        assert_eq!(air65.selected.map(|model| model.id.as_str()), Some("nuphy-air65-v3"));
        let node = pick("19F5", "2620", "", None, "Node 100 LP Dongle", &models);
        assert_eq!(node.selected.map(|model| model.id.as_str()), Some("nuphy-node-100-lp"));
    }

    #[test]
    fn razer_viper_v3_pro_se_and_v4_pro_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        let se = models
            .get("razer-viper-v3-pro-se")
            .expect("缺少 Viper V3 Pro SE 型号");
        assert_eq!(se.profile, "razer-90b-feature");
        let v4 = models
            .get("razer-viper-v4-pro")
            .expect("缺少 Viper V4 Pro 型号");
        assert_eq!(v4.profile, "razer-90b-feature");

        for pid in ["00DE", "00DF"] {
            assert!(
                for_ids("1532", pid, "", &models)
                    .iter()
                    .any(|model| model.id == "razer-viper-v3-pro-se"),
                "1532:{pid} 应扫到 Viper V3 Pro SE 候选"
            );
            let picked = pick("1532", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("razer-viper-v3-pro-se"),
                "1532:{pid}"
            );
        }
        for pid in ["00E5", "00E6"] {
            assert!(
                for_ids("1532", pid, "", &models)
                    .iter()
                    .any(|model| model.id == "razer-viper-v4-pro"),
                "1532:{pid} 应扫到 Viper V4 Pro 候选"
            );
            let picked = pick("1532", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("razer-viper-v4-pro"),
                "1532:{pid}"
            );
        }
    }

    #[test]
    fn razer_viper_v2_pro_model_maps_wireless_and_wired_pids() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let v2 = models
            .get("razer-viper-v2-pro")
            .expect("缺少 Viper V2 Pro 型号");
        assert_eq!(v2.profile, "razer-90b-feature");
        assert_eq!(v2.known_ids.len(), 1);
        assert_eq!(v2.known_ids[0].vid, "1532");
        assert_eq!(v2.known_ids[0].pid, "00A6");
        assert_eq!(v2.known_ids[0].wired_pid, "00A5");
        for pid in ["00A5", "00A6"] {
            let picked = pick("1532", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("razer-viper-v2-pro"),
                "1532:{pid}"
            );
        }
    }

    #[test]
    fn atk_373b_11d9_is_shared_by_a9_ultimate_f1_v2_and_x1_v2_not_f1() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let mut ids: Vec<&str> = for_ids("373B", "11D9", "", &models)
            .iter()
            .map(|model| model.id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec!["atk-a9-ultimate", "atk-f1-v2", "atk-x1-v2"]);
        let generic = pick(
            "373B",
            "11D9",
            "",
            None,
            "Wireless mouse 8k dongle-L",
            &models,
        );
        assert_eq!(generic.selected.map(|model| model.id.as_str()), None);
        for (product, expected) in [
            ("ATK X1 V2", "atk-x1-v2"),
            ("ATK F1 V2", "atk-f1-v2"),
            ("ATK A9 Ultimate", "atk-a9-ultimate"),
        ] {
            assert_eq!(
                pick("373B", "11D9", "", None, product, &models)
                    .selected
                    .map(|model| model.id.as_str()),
                Some(expected),
                "{product}"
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
        assert_eq!(models["mchose-g87-v2"].profile, "mchose-glw-keyboard");
        assert_eq!(models["mchose-k99-v3"].profile, "mchose-glw-keyboard");
        assert_eq!(models["mchose-k87s"].profile, "mchose-glw-keyboard");
        let k99 = pick("3837", "3033", "", None, "MCHOSE K99 V3 2.4G", &models);
        assert_eq!(k99.selected.map(|model| model.id.as_str()), Some("mchose-k99-v3"));
        assert_eq!(models["mchose-x9"].profile, "mchose-v9-headset");
        assert_eq!(models["mchose-v9-pro2"].profile, "mchose-v9-pro2-headset");
        assert_eq!(models["vxe-mad-r"].profile, "compx-ff02-17b");
    }

    #[test]
    fn issue27_mchose_k99_05ac_024f_resolves_by_code_and_keeps_read_filter() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let profile = &profiles["mchose-kb"];
        assert!(profile.request.read_matching, "保留回包过滤");
        assert!(
            profile
                .known_ids
                .iter()
                .any(|id| id.vid == "05AC" && id.pid == "024F")
        );
        let k99 = models.get("mchose-k99").expect("缺少 K99 型号");
        assert_eq!(k99.model_code, Some(0x0077));
        assert!(
            k99.known_ids
                .iter()
                .any(|id| id.vid == "05AC" && id.pid == "024F")
        );
        let picked = pick(
            "05AC",
            "024F",
            "",
            Some(0x0077),
            "2.4G Wireless Receiver",
            &models,
        );
        assert_eq!(
            picked.selected.map(|model| model.id.as_str()),
            Some("mchose-k99")
        );
        // 共享 PID 的自动协议归属不变，AULA/GANSS/Lofree/SONiX 不受影响。
        assert_eq!(
            crate::battery::profiles::for_ids("05AC", "024F", "", &profiles)
                .map(|profile| profile.id.as_str()),
            Some("aula-f108")
        );
    }

    #[test]
    fn dailing_g4_model_resolves_its_profile() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let g4 = models.get("dailing-g4").expect("缺少戴灵 G4 型号");
        assert_eq!(g4.label, "戴灵 DaiLing G4 耳机");
        assert_eq!(g4.profile, "dailing-g4");
        assert!(
            g4.known_ids
                .iter()
                .any(|id| id.vid == "3654" && id.pid == "4255")
        );
        let picked = pick("3654", "4255", "", None, "DaiLing G4", &models);
        assert_eq!(
            picked.selected.map(|model| model.id.as_str()),
            Some("dailing-g4")
        );
    }

    #[test]
    fn issue23_devices_have_models_and_candidates() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        let k75 = models.get("monka-k75").expect("缺少魔咖 K75 型号");
        assert_eq!(k75.profile, "sonix-keyboard");
        assert!(k75.known_ids.iter().any(|known| known.vid == "05AC" && known.pid == "024F"));
        // 显式绑定 sonix-keyboard 会顶掉同名合成型号；保留通用 SONiX 型号以维持其它 VID 的候选。
        assert!(models.contains_key("sonix-keyboard"));
        assert!(models["sonix-keyboard"].known_ids.iter().all(|known| {
            !(known.vid == "0C45" && known.pid == "FEFC")
        }));
        let aula_hfd = models.get("aula-f87-pro-v2c").expect("缺少 AULA HFD 型号");
        assert_eq!(aula_hfd.profile, "aula-hfd-2g4-keyboard");
        assert!(aula_hfd.known_ids.iter().any(|known| known.vid == "0C45" && known.pid == "FEFC"));
        let candidates = for_ids("05AC", "024F", "", &models);
        assert!(candidates.iter().any(|model| model.id == "monka-k75"));
        assert!(candidates.iter().any(|model| model.id == "ganss-gs3104"));
        assert!(candidates.iter().any(|model| model.id == "aula-f108"));
        let picked = pick("05AC", "024F", "", None, "MONKA K75 Dongle", &models);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("monka-k75"));

        let l8 = models.get("machenike-l8-air").expect("缺少机械师 L8 Air 型号");
        assert_eq!(l8.profile, "iton-l8-air");
        assert_eq!(l8.known_ids.len(), 1);
        assert_eq!(l8.known_ids[0].vid, "369B");
        assert_eq!(l8.known_ids[0].pid, "0054");
        assert_eq!(l8.known_ids[0].wired_pid, "0053");
        for (pid, wired) in [("0054", ""), ("0053", ""), ("0054", "0053")] {
            let candidates = for_ids("369B", pid, wired, &models);
            assert!(
                candidates.iter().any(|model| model.id == "machenike-l8-air"),
                "369B:{pid} 应扫到 L8 Air 候选"
            );
        }
        // 同厂商旧型号 ML903 不受影响。
        assert!(for_ids("369B", "0234", "", &models)
            .iter()
            .any(|model| model.id.contains("ml903")));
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
            ("mchose-g98-v3", "mchose-qhw-0900-keyboard", "3837", "1015"),
            ("mchose-k87-v3", "mchose-qhw-0900-keyboard", "3837", "1015"),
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
        // 这些协议现在有显式型号或仍由 synthetic() 自动生成，均须有 non-empty known_ids。
        for id in [
            "dualsense-usb-passive",
            "dualshock4-usb-passive",
            "eightbitdo-passive",
            "sony-pulse-passive",
            "jbl-quantum-passive",
            "rapoo-vt3pro-passive",
            "mchose-a7v2-input-passive",
        ] {
            let matching: Vec<&Model> = models
                .values()
                .filter(|model| model.profile == id)
                .collect();
            assert!(!matching.is_empty(), "{id} 应有型号条目");
            assert!(
                matching.iter().all(|model| !model.known_ids.is_empty()),
                "{id} 型号应继承协议表的 known_ids"
            );
        }
    }

    #[test]
    fn every_model_pid_is_claimed_by_its_profile() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        // 虚拟设备全量核对：每个型号认领的 VID:PID 必须被其默认协议认领，
        // 否则添加页扫到的设备会按另一套协议读取（复用批次的两张表漂移）。
        let mut gaps = Vec::new();
        for model in models.values() {
            if matches!(model.profile.as_str(), "wgi" | "xinput") {
                assert!(
                    !model.known_ids.is_empty(),
                    "系统通道型号 {} 缺少 known_ids",
                    model.id
                );
                continue;
            }
            let profile = profiles
                .get(&model.profile)
                .unwrap_or_else(|| panic!("型号 {} 的协议 {} 不存在", model.id, model.profile));
            for known in &model.known_ids {
                for pid in [&known.pid, &known.wired_pid] {
                    if pid.is_empty() {
                        continue;
                    }
                    if !profile
                        .known_ids
                        .iter()
                        .any(|k| k.vid == known.vid && (k.pid == *pid || k.wired_pid == *pid))
                    {
                        gaps.push(format!(
                            "{} ({vid}:{pid}) -> {}",
                            model.id,
                            profile.id,
                            vid = known.vid,
                            pid = pid
                        ));
                    }
                }
            }
        }
        assert!(gaps.is_empty(), "型号与协议表漂移：{gaps:#?}");
    }

    #[test]
    fn community12_virtual_devices_have_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        // 虚拟设备全量核对：43 条新协议的每个 VID:PID 在添加页都要能扫到型号候选，
        // 且至少一个候选的默认协议就是该协议（显式或 synthetic 均可）。
        let mut pairs = 0;
        for id in [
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
        ] {
            let profile = &profiles[id];
            for known in &profile.known_ids {
                let candidates = for_ids(&known.vid, &known.pid, "", &models);
                assert!(
                    candidates.iter().any(|model| model.profile == id),
                    "{vid}:{pid} 应扫到协议 {id} 的型号候选",
                    vid = known.vid,
                    pid = known.pid
                );
                pairs += 1;
            }
        }
        assert_eq!(pairs, 192, "astro-a30-f2 增加 0050/004F 两个 VID:PID 对");
        // 产品串挑选：单候选直接选定，多候选按产品名分流。
        let picked = pick("36BC", "0001", "", None, "Fractal Design Scape", &models);
        assert_eq!(
            picked.selected.map(|model| model.profile.as_str()),
            Some("fractal-scape")
        );
        let picked = pick("3434", "0A50", "", None, "Keychron K5 Max", &models);
        assert_eq!(
            picked.selected.map(|model| model.profile.as_str()),
            Some("keychron-k5max")
        );
    }

    #[test]
    fn aula_hero68_and_eweadn_x98_share_profile_with_product_split() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for id in ["aula-hero68-air", "eweadn-x98-pro"] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, "aula-hero68-air", "{id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "372E" && known.pid == "106C"),
                "{id} 应认领 372E:106C"
            );
        }
        let candidates: Vec<&str> = for_ids("372E", "106C", "", &models)
            .into_iter()
            .map(|model| model.id.as_str())
            .collect();
        assert!(candidates.contains(&"aula-hero68-air"), "{candidates:?}");
        assert!(candidates.contains(&"eweadn-x98-pro"), "{candidates:?}");
        let x98 = pick("372E", "106C", "", None, "X98", &models);
        assert_eq!(x98.selected.map(|model| model.id.as_str()), Some("eweadn-x98-pro"));
        let hero = pick("372E", "106C", "", None, "HERO 68 Air", &models);
        assert_eq!(hero.selected.map(|model| model.id.as_str()), Some("aula-hero68-air"));
        let unknown = pick("372E", "106C", "", None, "8K Wireless Receiver", &models);
        assert_eq!(unknown.selected, None, "产品串无法区分时留给添加窗手选");
    }

    #[test]
    fn observed_wired_pid_matches_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let candidates = for_ids("373B", "10C7", "", &models);
        let ids: Vec<&str> = candidates.iter().map(|model| model.id.as_str()).collect();
        assert!(ids.contains(&"vxe-r1"), "{ids:?}");
        assert!(ids.contains(&"vxe-v3-nk-mouse"), "{ids:?}");
    }

    #[test]
    fn atk_u2_models_claim_their_pids_on_vxe_v3_nk() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, vid, pid, wired) in [
            ("atk-u2-se", "373B", "10C9", ""),
            ("atk-u2", "373B", "10C9", ""),
            ("atk-u2-plus", "373B", "10C9", "126C"),
            ("atk-u2-ultra", "373B", "111A", ""),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, "vxe-v3-nk", "{id}");
            assert!(model.products.is_empty(), "{id}");
            assert!(
                model.known_ids.iter().any(|known| {
                    known.vid == vid && known.pid == pid && known.wired_pid == wired
                }),
                "{id} 应认领 {vid}:{pid} (wired {wired})"
            );
        }
        let ids = |vid: &str, pid: &str, wired: &str| -> Vec<String> {
            for_ids(vid, pid, wired, &models)
                .into_iter()
                .map(|model| model.id.clone())
                .collect()
        };
        let ten_c9 = ids("373B", "10C9", "");
        for id in ["atk-u2-se", "atk-u2", "atk-u2-plus", "vxe-r1", "vxe-v3-nk-mouse"] {
            assert!(ten_c9.iter().any(|candidate| candidate == id), "{id}: {ten_c9:?}");
        }
        assert_eq!(ids("373B", "111A", ""), vec!["atk-u2-ultra".to_owned()]);
        assert_eq!(ids("373B", "126C", ""), vec!["atk-u2-plus".to_owned()]);
    }

    #[test]
    fn aula_g7_pro_splits_shared_4c4a_4155_by_product() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let aula = pick("4C4A", "4155", "", None, "AULA-G7Pro", &models);
        assert_eq!(aula.selected.map(|model| model.id.as_str()), Some("aula-g7-pro"));
        let graphite = pick("4C4A", "4155", "", None, "Graphite 2 Pro Wireless", &models);
        assert_eq!(graphite.selected.map(|model| model.id.as_str()), Some("io-graphite-2-pro"));
        let unknown = pick("4C4A", "4155", "", None, "Other Headset", &models);
        assert_eq!(unknown.selected.map(|model| model.id.as_str()), None);
        assert_eq!(unknown.candidates.len(), 2);
        assert_eq!(models["aula-g7-pro"].profile, "io-graphite-2-pro");
        assert!(models["aula-g7-pro"].keywords.contains("不支持电量"));
    }

    #[test]
    fn every_protocol_pid_has_a_model_entry() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let mut missing = Vec::new();
        for profile in profiles.values() {
            for known in &profile.known_ids {
                for pid in [&known.pid, &known.wired_pid] {
                    if pid.is_empty() {
                        continue;
                    }
                    let hit = models.values().any(|model| {
                        model.known_ids.iter().any(|k| {
                            k.vid.eq_ignore_ascii_case(&known.vid)
                                && (k.pid.eq_ignore_ascii_case(pid)
                                    || k.wired_pid.eq_ignore_ascii_case(pid))
                        })
                    });
                    if !hit {
                        missing.push(format!("{}: {}:{}", profile.id, known.vid, pid));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "协议层设备缺少型号条目：{missing:#?}");
    }

    #[test]
    fn feedback_device_and_protocol_only_devices_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        let mk87 = models.get("ajazz-mk87-screen").expect("缺少 AJAZZ MK87 带屏版型号");
        assert_eq!(mk87.profile, "sonix-keyboard");
        assert!(mk87.known_ids.iter().any(|k| k.vid == "0C45" && k.pid == "FEFE"));
        assert!(
            for_ids("0C45", "FEFE", "", &models)
                .iter()
                .any(|model| model.id == "ajazz-mk87-screen")
        );

        let basilisk = models.get("razer-basilisk-v3-pro").expect("缺少 Basilisk V3 Pro 型号");
        assert_eq!(basilisk.profile, "razer-90b-feature");
        let picked = pick("1532", "00AB", "", None, "", &models);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("razer-basilisk-v3-pro"));
        let pro35 = models.get("razer-basilisk-v3-pro-35k").expect("缺少 Basilisk V3 Pro 35K 型号");
        for pid in ["00CC", "00CD", "00D6", "00D7"] {
            assert!(pro35.known_ids.iter().any(|k| k.pid == pid), "35K 缺 {pid}");
        }

        let vgn = models.get("vgn-f1-pro-4k").expect("缺少 VGN F1 Pro 4K 型号");
        assert!(vgn.known_ids.iter().any(|k| k.pid == "F505" && k.wired_pid == "F506"));
        let f506 = pick("3554", "F506", "", None, "", &models);
        assert_eq!(f506.selected.map(|model| model.id.as_str()), Some("vgn-f1-pro-4k"));
    }

    #[test]
    fn plan12c_new_models_resolve_to_profiles() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (vid, pid, expected) in [
            ("37B0", "0048", "lamzu-maya-x"),
            ("3662", "2004", "feature-0x83-generic"),
            ("2022", "2869", "feature-0x83-generic"),
            ("046D", "0AF7", "logitech-pro-x2-lightspeed"),
            ("056D", "C077", "ichip-keyboard"),
            ("0DB0", "CBE2", "semico-keyboard"),
            ("0C45", "FEF9", "sonix-keyboard-65b"),
            ("248A", "FF4C", "machenike-l7"),
            ("1038", "2255", "steelseries-arctis-nova5"),
            ("03F0", "0CBD", "hyperx-pulsefire-haste2"),
            ("3434", "0A80", "keychron-qmk"),
            ("3434", "D033", "keychron-m-series"),
            ("3434", "D05A", "keychron-link-km"),
            ("3367", "1960", "endgame-gear"),
            ("054C", "0E4C", "sony-pulse-passive"),
            ("0B05", "1B67", "asus-rog-omni-mouse"),
            ("1915", "AE8A", "ninjutso-sora-v2"),
            ("248A", "FA02", "niceboy-zircon"),
            ("25A7", "FA0A", "areson-25a7"),
            ("373B", "11DC", "atk-vxe-nordic54"),
            ("1915", "073A", "waizowl-ogm"),
            ("369B", "0024", "thunderobot-ml903"),
        ] {
            let profiles: Vec<&str> = for_ids(vid, pid, "", &models)
                .iter()
                .map(|model| model.profile.as_str())
                .collect();
            assert!(
                profiles.contains(&expected),
                "{vid}:{pid} 应含协议 {expected}: {profiles:?}"
            );
        }
        let picked = pick("046D", "0AF7", "", None, "", &models);
        assert_eq!(
            picked.selected.map(|model| model.profile.as_str()),
            Some("logitech-pro-x2-lightspeed")
        );
        let picked = pick("248A", "FF4C", "", None, "", &models);
        assert_eq!(
            picked.selected.map(|model| model.profile.as_str()),
            Some("machenike-l7")
        );
    }

    #[test]
    fn plan12f_new_and_batch_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (vid, pid, expected) in [
            ("14A5", "C018", "compx-report8"),
            ("3554", "FB63", "compx-report8"),
            ("373B", "129D", "compx-report8"),
            ("372E", "101C", "eweadn-s9pro"),
            ("374A", "A316", "eweadn-s9pro"),
            ("258A", "0148", "bytech-20b-keyboard"),
            ("3434", "D05B", "keychron-link-km"),
            ("24AE", "1B06", "raptoo-vt-passive"),
            ("1D57", "211B", "delux-inphic-passive"),
            ("1532", "0095", "razer-90b-feature"),
            ("1532", "0567", "razer-kraken-v4"),
            ("1532", "0A49", "razer-headset-64b"),
            ("0951", "1743", "hyperx-cloud-alpha-wireless"),
            ("03F0", "0D93", "hyperx-cloud2-wireless"),
            ("0B05", "1A24", "asus-rog-mouse"),
            ("0B05", "1E6B", "asus-rog-pelta"),
            ("093A", "EA01", "ninjutso-ten-sora3"),
            ("3710", "3404", "pulsar-fusion2"),
            ("1915", "072D", "waizowl-ogm"),
            ("258A", "2027", "glorious-model-wireless"),
            ("33E4", "00AA", "g-wolves-old"),
            ("36A7", "A871", "feature-0x83-generic"),
            ("12D1", "10D1", "evision-mouse"),
            ("0B05", "1A83", "asus-rog-keyboard"),
            ("093A", "821D", "glorious-model-i2-passive"),
            ("372E", "103E", "aula-hero68-xs"),
            ("1B1C", "0A51", "corsair-void-legacy"),
            ("1B1C", "0A3F", "corsair-bragi"),
            ("3738", "00F0", "audeze-maxwell"),
            ("A8A4", "2255", "yjx-mouse-f0"),
            ("248A", "5C2E", "ajazz-5c2f"),
        ] {
            let profiles: Vec<&str> = for_ids(vid, pid, "", &models)
                .iter()
                .map(|model| model.profile.as_str())
                .collect();
            assert!(
                profiles.contains(&expected),
                "{vid}:{pid} 应含协议 {expected}: {profiles:?}"
            );
        }
        for (vid, pid, id) in [
            ("12D1", "10D1", "evision-huawei-cd26se"),
            ("0B05", "1A83", "asus-rog-azoth-cable"),
            ("093A", "821D", "glorious-model-i2-wireless"),
            ("372E", "103E", "aula-hero68-xs"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some(id),
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn plan12g_remaining_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (vid, pid, expected) in [
            ("484D", "1002", "pulsar-fusion2"),
            ("373B", "124C", "atk-vxe-nordic54"),
            ("374A", "A281", "rongyuan-keyboard"),
            ("3537", "1022", "gamesir-report12-f2"),
            ("3837", "4028", "mchose-a7-v3"),
            ("3837", "4010", "mchose-inverted-ff01"),
            ("41E4", "1102", "mchose-inverted-ff01"),
            ("0B0E", "2517", "jabra-gnp-headset"),
            ("0B0E", "2519", "jabra-gnp-headset"),
            ("0B0E", "2546", "jabra-gnp-headset"),
            ("374A", "A334", "rongyuan-mouse"),
            ("0BDA", "FFE6", "motospeed-realtek"),
            ("0BDA", "FFF2", "motospeed-realtek"),
        ] {
            let profiles: Vec<&str> = for_ids(vid, pid, "", &models)
                .iter()
                .map(|model| model.profile.as_str())
                .collect();
            assert!(
                profiles.contains(&expected),
                "{vid}:{pid} 应含协议 {expected}: {profiles:?}"
            );
        }
        for (vid, pid, id) in [
            ("3837", "4010", "mchose-ax5-v2-cable"),
            ("0B0E", "2517", "jabra-evolve2-65-flex"),
            ("0B0E", "2519", "jabra-evolve2-65-flex-usb"),
            ("374A", "A334", "valkyrie-vk-m5-evo"),
            ("0BDA", "FFE6", "motospeed-l7-mix-8k"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(picked.selected.map(|model| model.id.as_str()), Some(id), "{vid}:{pid}");
        }
        let jabra_usb = models
            .get("jabra-evolve2-65-flex-usb")
            .expect("缺少 Jabra Evolve2 65 Flex USB 直连型号");
        assert_eq!(jabra_usb.label, "捷波朗 Jabra Evolve2 65 Flex 耳机（USB 直连）");
        assert_eq!(jabra_usb.vendor, "捷波朗 Jabra");
        assert_eq!(jabra_usb.icon, "headset");
        assert_eq!(jabra_usb.link, "USB");
        assert_eq!(jabra_usb.profile, "jabra-gnp-headset");
        assert!(jabra_usb.keywords.contains("Jabra"));
        assert!(jabra_usb.keywords.contains("2519"));
        assert!(
            jabra_usb
                .known_ids
                .iter()
                .any(|known| known.vid == "0B0E" && known.pid == "2519")
        );
    }

    #[test]
    fn connection_metadata_defaults_and_choice_relay() {
        // 旧型号 JSON 不含连接字段时按空串解析。
        let legacy: Model = serde_json::from_str(
            r#"{"label":"Legacy","profile":"p1","known_ids":[{"vid":"11","pid":"22","wired_pid":""}]}"#,
        )
        .unwrap();
        assert!(legacy.wired_vid.is_empty());
        assert!(legacy.wired_match.is_empty());
        assert!(legacy.wireless_vid.is_empty());
        assert!(legacy.wireless_pid.is_empty());
        assert!(legacy.bt_match.is_empty());

        let model = normalize_model(Model {
            id: " m1 ".to_owned(),
            label: " Demo ".to_owned(),
            vendor: "V".to_owned(),
            icon: String::new(),
            link: String::new(),
            profile: " p1 ".to_owned(),
            known_ids: vec![KnownId {
                vid: "373b".to_owned(),
                pid: "10c9".to_owned(),
                wired_pid: "10c7".to_owned(),
            }],
            model_code: None,
            identity_codes: Vec::new(),
            products: Vec::new(),
            keywords: String::new(),
            wired_vid: " 20dd ".to_owned(),
            wired_match: "  L8 Air  ".to_owned(),
            wireless_vid: "20bc".to_owned(),
            wireless_pid: "5127".to_owned(),
            bt_match: " Xbox Wireless Controller, 鲲鹏 40 ".to_owned(),
        })
        .unwrap();
        assert_eq!(model.wired_vid, "20DD");
        assert_eq!(model.wired_match, "L8 Air");
        assert_eq!(model.wireless_vid, "20BC");
        assert_eq!(model.wireless_pid, "5127");
        assert_eq!(model.bt_match, "Xbox Wireless Controller, 鲲鹏 40");

        let picked = choice(&model);
        assert_eq!(picked.wired_vid, "20DD");
        assert_eq!(picked.wired_pid, "10C7");
        assert_eq!(picked.wired_match, "L8 Air");
        assert_eq!(picked.wireless_vid, "20BC");
        assert_eq!(picked.wireless_pid, "5127");
        assert_eq!(picked.bt_match, "Xbox Wireless Controller, 鲲鹏 40");

        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        assert_eq!(choice(&models["vxe-r1"]).wired_pid, "10C7");
        assert_eq!(choice(&models["machenike-l8-air"]).wired_pid, "0053");
    }

    #[test]
    fn choice_for_matches_scanned_pid_and_clears_other_wired_pid() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let zero = &models["atk-zero"];
        assert_eq!(choice(zero).wired_pid, "1154");
        assert_eq!(choice_for(zero, "373B", "124F").wired_pid, "");
        assert_eq!(choice_for(zero, "373B", "1216").wired_pid, "");
        assert_eq!(choice_for(zero, "373B", "1155").wired_pid, "1154");
        assert_eq!(choice_for(zero, "373B", "1154").wired_pid, "1154");
        assert_eq!(choice_for(zero, "1234", "1155").wired_pid, "");
        assert_eq!(choice_for(zero, "373B", "FFFF").wired_pid, "");
    }

    #[test]
    fn identity_codes_only_select_their_exact_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        // VXE R1 已知身份集合（ATK HUB：R1 11/12/127、R1 NK 57/67 → CID 2）。
        let r1 = &models["vxe-r1"];
        for mid in [11u8, 12, 57, 67, 127] {
            assert!(
                r1.identity_codes.contains(&(0x0200 | u16::from(mid))),
                "vxe-r1 缺少身份码 2/{mid}"
            );
            let picked = pick("373B", "10C9", "", Some(0x0200 | u16::from(mid)), "NK mouse NANO dongle", &models);
            assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("vxe-r1"), "2/{mid}");
        }
        // 实测本机 2/72 按 ATK HUB 归 VXE V3 NK，不是 R1：只选中 vxe-v3-nk-mouse。
        assert_eq!(models["vxe-v3-nk-mouse"].identity_codes, vec![0x0248]);
        let v3 = pick("373B", "10C9", "", Some(0x0248), "NK mouse NANO dongle", &models);
        assert_eq!(v3.selected.map(|model| model.id.as_str()), Some("vxe-v3-nk-mouse"));
        // 反馈日志 373B:10C9：CompX CID 2 / MID 84（0x0254）→ ATK HUB 归 ATK A9 NK。
        assert_eq!(models["atk-a9-nk"].identity_codes, vec![0x0254]);
        let a9 = pick("373B", "10C9", "", Some(0x0254), "NK mouse NANO dongle", &models);
        assert_eq!(a9.selected.map(|model| model.id.as_str()), Some("atk-a9-nk"));
        assert!(!a9.ambiguous());
        // 其他未知/同协议身份（ATK U2 2/78/79/92/109）不得冒选 VXE R1 或 V3 NK。
        for code in [0x024Eu16, 0x024Fu16, 0x025Cu16, 0x026Du16, 0x0000] {
            let picked = pick("373B", "10C9", "", Some(code), "NK mouse NANO dongle", &models);
            assert_eq!(picked.selected.map(|model| model.id.as_str()), None, "0x{code:04X}");
            assert_eq!(picked.candidates.len(), 6);
        }

        // MCHOSE 3837:1015：配对本体 PID 0x2023/2024 → K87 V3，0x2025/2026 → G98 V3，0x2029/202A → G87 V3。
        for (code, id) in [
            (0x2023u16, "mchose-k87-v3"),
            (0x2024, "mchose-k87-v3"),
            (0x2025, "mchose-g98-v3"),
            (0x2026, "mchose-g98-v3"),
            (0x2029, "mchose-g87-v3"),
            (0x202A, "mchose-g87-v3"),
        ] {
            let picked = pick("3837", "1015", "", Some(code), "", &models);
            assert_eq!(picked.selected.map(|model| model.id.as_str()), Some(id), "0x{code:04X}");
        }
        let unresolved = pick("3837", "1015", "", None, "", &models);
        assert_eq!(unresolved.selected.map(|model| model.id.as_str()), None);
        assert_eq!(unresolved.candidates.len(), 3);
        assert_eq!(models["mchose-g98-v3"].profile, "mchose-qhw-0900-keyboard");
        assert_eq!(models["mchose-k87-v3"].profile, "mchose-qhw-0900-keyboard");
        assert_eq!(models["mchose-g98-v3"].icon, "keyboard");
        assert_eq!(models["mchose-k87-v3"].icon, "keyboard");
    }

    #[test]
    fn lamzu_373e_maya_x_maps_only_to_maya_x_profile() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        assert!(!models.contains_key("lamzu-maya-x-373e"));
        for pid in ["001C", "001D", "001E"] {
            let hits: Vec<&str> =
                crate::battery::profiles::exact_matches("373E", pid, "", &profiles)
                    .iter()
                    .map(|profile| profile.id.as_str())
                    .collect();
            assert_eq!(hits, vec!["lamzu-maya-x"], "373E:{pid}");
            let picked = pick("373E", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("lamzu-maya-x"),
                "373E:{pid}"
            );
        }
        let maya_x = &profiles["lamzu-maya-x"];
        for pid in ["0009", "000F", "0010"] {
            assert!(
                !maya_x
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "37B0" && known.pid == pid),
                "lamzu-maya-x 不应重复声明 37B0:{pid}"
            );
        }
        let inca = &profiles["lamzu-inca"];
        assert!(!inca.known_ids.iter().any(|known| known.vid == "373E"));
        assert!(!models.contains_key("p12b-lamzu-maya-x-37b0-000f"));
        for pid in ["0009", "000F", "0010"] {
            let hits: Vec<&str> =
                crate::battery::profiles::exact_matches("37B0", pid, "", &profiles)
                    .iter()
                    .map(|profile| profile.id.as_str())
                    .collect();
            assert_eq!(hits, vec!["lamzu-inca"], "37B0:{pid}");
            assert_eq!(
                crate::battery::profiles::for_ids("37B0", pid, "", &profiles)
                    .map(|profile| profile.id.as_str()),
                Some("lamzu-inca"),
                "37B0:{pid}"
            );
            let picked = pick("37B0", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("lamzu-inca"),
                "37B0:{pid}"
            );
        }
    }

    #[test]
    fn rk_r87_pro_selects_by_session_model_code_342() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let model = models
            .get("rk-r87-pro")
            .unwrap_or_else(|| panic!("缺少 rk-r87-pro 型号"));
        assert_eq!(model.profile, "aula-f75-f87pro");
        assert_eq!(model.model_code, Some(342));
        assert_eq!(model.vendor, "Royal Kludge");
        assert_eq!(model.icon, "keyboard");
        assert!(
            model
                .known_ids
                .iter()
                .any(|known| known.vid == "3554" && known.pid == "FA09"),
            "rk-r87-pro 应认领 3554:FA09"
        );
        let picked = pick(
            "3554",
            "FA09",
            "",
            Some(342),
            "2.4G Wireless Receiver",
            &models,
        );
        assert_eq!(
            picked.selected.map(|model| model.id.as_str()),
            Some("rk-r87-pro")
        );
    }

    #[test]
    fn aula_f75_f87pro_request_uses_pk_01_and_generic_fa09_frame() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &profiles["aula-f75-f87pro"];
        assert_eq!(profile.request.payload.len(), 20);
        assert_eq!(profile.request.payload[1], 0x4A);
        assert_eq!(profile.request.payload[2], 0x01);
        let checksum = profile
            .request
            .checksum
            .as_ref()
            .expect("应配置 sum8 校验");
        assert!(checksum.zero_target);
    }

    #[test]
    fn epos_models_claim_every_capricorn_pid_and_share_capricorn_profile() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, label, pairs) in [
            ("epos-h3pro", "音珀 EPOS H3PRO Hybrid 耳机", vec![("0303", "0101")]),
            (
                "epos-gsp670",
                "音珀 EPOS GSP 670 耳机",
                vec![("0089", ""), ("0300", "008A")],
            ),
            ("epos-gsa70s", "音珀 EPOS GSA 70S 耳机", vec![("0301", "")]),
            ("epos-gtw270", "音珀 EPOS GTW 270 Hybrid 耳机", vec![("009E", "")]),
            ("epos-h3-hybrid", "音珀 EPOS H3 Hybrid 耳机", vec![("0102", "")]),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, "epos-capricorn", "{id}");
            assert_eq!(model.label, label, "{id}");
            assert_eq!(model.vendor, "EPOS", "{id}");
            assert_eq!(model.icon, "headset", "{id}");
            assert_eq!(model.link, "2.4G", "{id}");
            assert!(model.keywords.contains("EPOS"), "{id}");
            for (pid, wired) in pairs {
                assert!(
                    model
                        .known_ids
                        .iter()
                        .any(|known| known.vid == "1395" && known.pid == pid && known.wired_pid == wired),
                    "{id} 应认领 1395:{pid} (wired {wired})"
                );
                for probe_pid in [pid, wired].into_iter().filter(|value| !value.is_empty()) {
                    let picked = pick("1395", probe_pid, "", None, "", &models);
                    assert_eq!(
                        picked.selected.map(|model| model.id.as_str()),
                        Some(id),
                        "1395:{probe_pid}"
                    );
                    assert_eq!(
                        crate::battery::profiles::for_ids("1395", probe_pid, "", &profiles)
                            .map(|profile| profile.id.as_str()),
                        Some("epos-capricorn"),
                        "1395:{probe_pid}"
                    );
                }
            }
        }
        // 型号标签全局唯一，1395 的每个 Capricorn PID 只落到唯一型号。
        let mut labels = HashSet::new();
        for model in models.values() {
            assert!(labels.insert(model.label.as_str()), "重复型号标签 {}", model.label);
        }
        for pid in ["0303", "0101", "0089", "0300", "008A", "0301", "009E", "0102"] {
            let candidates = for_ids("1395", pid, "", &models);
            assert_eq!(candidates.len(), 1, "1395:{pid} 候选应唯一");
            assert_eq!(candidates[0].profile, "epos-capricorn", "1395:{pid}");
        }
    }

    #[test]
    fn sony_pulse_explore_and_inzone_buds_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, label, link, profile, vid, pid) in [
            (
                "sony-pulse-explore",
                "索尼 Sony PULSE Explore 耳机",
                "2.4G",
                "sony-pulse-explore",
                "054C",
                "0ECC",
            ),
            (
                "sony-pulse-explore-usb",
                "索尼 Sony PULSE Explore 耳机（USB 充电盒）",
                "USB",
                "sony-pulse-explore",
                "054C",
                "0ED0",
            ),
            (
                "sony-inzone-buds",
                "索尼 Sony INZONE Buds 耳机",
                "2.4G",
                "sony-inzone-buds",
                "054C",
                "0EC2",
            ),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.label, label, "{id}");
            assert_eq!(model.vendor, "索尼 Sony", "{id}");
            assert_eq!(model.icon, "headset", "{id}");
            assert_eq!(model.link, link, "{id}");
            assert_eq!(model.profile, profile, "{id}");
            assert!(
                model.keywords.contains(vid) && model.keywords.contains(pid),
                "{id} keywords 应含 {vid} {pid}"
            );
            assert!(
                model.keywords.contains("PULSE Explore") || model.keywords.contains("INZONE Buds"),
                "{id}"
            );
            assert_eq!(
                models.values().filter(|item| item.label == label).count(),
                1,
                "重复型号标签 {label}"
            );
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|item| item.id.as_str()),
                Some(id),
                "{vid}:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids(vid, pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some(profile),
                "{vid}:{pid}"
            );
        }
        // 接收器、USB 盒与 INZONE Buds 各自只落到一个型号。
        for pid in ["0ECC", "0ED0", "0EC2"] {
            assert_eq!(for_ids("054C", pid, "", &models).len(), 1, "054C:{pid}");
        }
    }

    #[test]
    fn vgn_f503_models_share_moba_profile_and_candidates() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let candidates: Vec<&str> = for_ids("3554", "F503", "", &models)
            .into_iter()
            .map(|model| model.id.as_str())
            .collect();
        for id in [
            "vgn-f1-moba-f503",
            "vgn-f1-pro-f503",
            "vgn-f1-pro-max-f503",
        ] {
            assert!(
                candidates.contains(&id),
                "3554:F503 候选缺少 {id}: {candidates:?}"
            );
            let model = models
                .get(id)
                .unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.profile, "vgn-f1-moba-f503", "{id}");
            assert_eq!(model.vendor, "VGN", "{id}");
            assert_eq!(model.icon, "mouse", "{id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "3554" && known.pid == "F503"),
                "{id} 应认领 3554:F503"
            );
        }
    }

    #[test]
    fn steelseries_new_headset_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, label, profile, pids) in [
            (
                "steelseries-arctis9",
                "赛睿 SteelSeries Arctis 9 耳机",
                "steelseries-arctis9",
                vec!["12C2", "12C4"],
            ),
            (
                "steelseries-arctis-pro-wireless",
                "赛睿 SteelSeries Arctis Pro Wireless 耳机",
                "steelseries-arctis-pro-wireless",
                vec!["1290"],
            ),
            (
                "steelseries-nova-elite",
                "赛睿 SteelSeries Arctis Nova Elite 耳机",
                "steelseries-nova-elite",
                vec!["2244"],
            ),
            (
                "steelseries-nova-pro-omni",
                "赛睿 SteelSeries Arctis Nova Pro Omni 耳机",
                "steelseries-nova-pro-omni",
                vec!["2290"],
            ),
            (
                "steelseries-gamebuds-x",
                "赛睿 SteelSeries Arctis GameBuds X 耳机",
                "steelseries-gamebuds",
                vec!["2317"],
            ),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.label, label, "{id}");
            assert_eq!(model.vendor, "赛睿 SteelSeries", "{id}");
            assert_eq!(model.icon, "headset", "{id}");
            assert_eq!(model.link, "2.4G", "{id}");
            assert_eq!(model.profile, profile, "{id}");
            assert!(
                model.keywords.contains("1038"),
                "{id} keywords 应含 VID 1038"
            );
            assert!(
                models
                    .values()
                    .filter(|item| item.label == label)
                    .count()
                    == 1,
                "重复型号标签 {label}"
            );
            for pid in &pids {
                assert!(
                    model
                        .known_ids
                        .iter()
                        .any(|known| known.vid == "1038" && known.pid == *pid),
                    "{id} 应认领 1038:{pid}"
                );
                assert!(
                    model.keywords.contains(pid),
                    "{id} keywords 应含 PID {pid}"
                );
                let picked = pick("1038", pid, "", None, "", &models);
                assert_eq!(
                    picked.selected.map(|item| item.id.as_str()),
                    Some(id),
                    "1038:{pid}"
                );
                assert_eq!(
                    crate::battery::profiles::for_ids("1038", pid, "", &profiles)
                        .map(|item| item.id.as_str()),
                    Some(profile),
                    "1038:{pid}"
                );
                assert_eq!(for_ids("1038", pid, "", &models).len(), 1, "1038:{pid}");
            }
        }
        // GameBuds X 复用现有 GameBuds 协议，原有 230A 型号保持不变。
        assert_eq!(models["steelseries-gamebuds"].profile, "steelseries-gamebuds");
        assert!(
            models["steelseries-gamebuds"]
                .known_ids
                .iter()
                .any(|known| known.vid == "1038" && known.pid == "230A")
        );
        assert_eq!(
            pick("1038", "230A", "", None, "", &models)
                .selected
                .map(|item| item.id.as_str()),
            Some("steelseries-gamebuds")
        );
    }

    #[test]
    fn logitech_centurion_models_resolve_and_g522_migrates() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (id, label, pid, wired) in [
            (
                "logitech-g522",
                "罗技 Logitech G522 LIGHTSPEED 耳机",
                "0B18",
                "",
            ),
            (
                "logitech-pro-x3-lightspeed",
                "罗技 Logitech G PRO X 3 LIGHTSPEED 耳机",
                "0B45",
                "",
            ),
            (
                "logitech-astro-a20-x",
                "罗技 Logitech ASTRO A20 X 耳机",
                "0B35",
                "0B2E",
            ),
        ] {
            let model = models.get(id).unwrap_or_else(|| panic!("缺少型号 {id}"));
            assert_eq!(model.label, label, "{id}");
            assert_eq!(model.vendor, "罗技 Logitech", "{id}");
            assert_eq!(model.icon, "headset", "{id}");
            assert_eq!(model.link, "2.4G", "{id}");
            assert_eq!(model.profile, "logitech-centurion", "{id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "046D" && known.pid == pid && known.wired_pid == wired),
                "{id} 应认领 046D:{pid} (wired {wired})"
            );
            assert_eq!(
                models.values().filter(|item| item.label == label).count(),
                1,
                "重复型号标签 {label}"
            );
            for probe in [pid, wired].into_iter().filter(|value| !value.is_empty()) {
                let picked = pick("046D", probe, "", None, "", &models);
                assert_eq!(
                    picked.selected.map(|item| item.id.as_str()),
                    Some(id),
                    "046D:{probe}"
                );
                assert_eq!(
                    crate::battery::profiles::for_ids("046D", probe, "", &profiles)
                        .map(|item| item.id.as_str()),
                    Some("logitech-centurion"),
                    "046D:{probe}"
                );
            }
        }
        // G522 模型只更新协议，保留 ID / label；G325 与旧 PRO X 2 不受影响。
        assert_eq!(models["logitech-g522"].id, "logitech-g522");
        assert_eq!(models["logitech-g325"].profile, "logitech-g325");
        assert_eq!(
            pick("046D", "0B21", "", None, "", &models)
                .selected
                .map(|item| item.id.as_str()),
            Some("logitech-g325")
        );
        assert_eq!(
            models["logitech-pro-x2-lightspeed"].profile,
            "logitech-pro-x2-lightspeed"
        );
        assert_eq!(
            pick("046D", "0AF7", "", None, "", &models)
                .selected
                .map(|item| item.id.as_str()),
            Some("logitech-pro-x2-lightspeed")
        );
        // 新 profile 的每个 VID:PID 只落到唯一型号。
        for pid in ["0B18", "0B45", "0B35", "0B2E"] {
            assert_eq!(for_ids("046D", pid, "", &models).len(), 1, "046D:{pid}");
        }
    }

    #[test]
    fn ajazz_ahub_models_cover_all_pids_and_migrate_ed00() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let profile = &profiles["ajazz-ahub"];
        assert_eq!(profile.known_ids.len(), 60);
        assert!(!models.contains_key("p12-363c-ed00"));
        assert!(
            models
                .values()
                .all(|model| !model.label.contains("363C:ED00"))
        );

        let ed00 = pick("363C", "ED00", "", None, "", &models);
        assert_eq!(
            ed00.selected.map(|model| model.id.as_str()),
            Some("ajazz-ahub-aj200p-nl-ai-mc")
        );
        assert_eq!(
            ed00.selected.map(|model| model.label.as_str()),
            Some("黑爵 AJAZZ AJ200P NL AI MC 鼠标")
        );
        // 60 个 PID 全部唯一落到 ajazz-ahub 的型号（含线材/接收器）。
        for known in &profile.known_ids {
            let candidates = for_ids(&known.vid, &known.pid, "", &models);
            assert_eq!(candidates.len(), 1, "363C:{} 候选应唯一", known.pid);
            let model = candidates[0];
            assert_eq!(model.profile, "ajazz-ahub", "{}", known.pid);
            assert_eq!(model.vendor, "黑爵 AJAZZ");
            assert_eq!(model.icon, "mouse");
            assert_eq!(model.link, "2.4G");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|item| item.vid == "363C" && item.pid == known.pid),
                "型号 {} 缺 363C:{}",
                model.id,
                known.pid
            );
        }
        // 标签唯一，K203（ED20）不收录。
        for model in models.values().filter(|model| model.profile == "ajazz-ahub") {
            assert_eq!(
                models.values().filter(|item| item.label == model.label).count(),
                1,
                "重复型号标签 {}",
                model.label
            );
        }
        assert!(for_ids("363C", "ED20", "", &models).is_empty());
        // 雷神 NearLink 363C PID 仍留在 thunderobot-ml903。
        for pid in ["FF93", "FF99", "FF9B", "FF9D", "FF9F"] {
            assert_eq!(
                crate::battery::profiles::for_ids("363C", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("thunderobot-ml903"),
                "363C:{pid}"
            );
            assert!(for_ids("363C", pid, "", &models)
                .iter()
                .any(|model| model.profile == "thunderobot-ml903"));
        }
    }

    #[test]
    fn batch_alienware_atk_hyperx_xiberia_rainy98_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        // Alienware 413C:211D 改为键盘身份，不再出现 AW920H。
        let alienware = models
            .get("alienware-pro-wireless")
            .expect("缺少 alienware-pro-wireless 型号");
        assert_eq!(alienware.label, "外星人 Alienware Pro Wireless 键盘");
        assert_eq!(alienware.vendor, "外星人 Alienware");
        assert_eq!(alienware.icon, "keyboard");
        assert_eq!(alienware.link, "2.4G");
        assert_eq!(alienware.profile, "alienware-pro-wireless");
        assert!(alienware.keywords.contains("413C") && alienware.keywords.contains("211D"));
        assert!(!models.contains_key("alienware-aw920h"));
        assert!(models.values().all(|model| !model.label.contains("AW920H")));
        assert_eq!(
            pick("413C", "211D", "", None, "", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("alienware-pro-wireless")
        );

        // ATK N9 V2 线材/接收器分型号（1261 Ultimate 线材、12D3 PRO 线材、12D5 ULTRA 线材）。
        for (vid, pid, id) in [
            ("373B", "1261", "atk-n9v2-ultimate"),
            ("373B", "1262", "atk-n9v2-ultimate"),
            ("373B", "12D3", "p12b-atk-n9v2-ultimate-373b-12d4"),
            ("373B", "12D4", "p12b-atk-n9v2-ultimate-373b-12d4"),
            ("373B", "12D5", "atk-n9v2-ultra"),
            ("373B", "12D6", "atk-n9v2-ultra"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some(id),
                "{vid}:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids(vid, pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("atk-n9v2-ultimate"),
                "{vid}:{pid}"
            );
        }
        assert_eq!(models["atk-n9v2-ultra"].label, "艾泰克 ATK N9 V2 ULTRA 耳机");
        assert_eq!(models["atk-n9v2-ultra"].icon, "headset");

        // HyperX Pulsefire Haste / Dart 线材与接收器。
        for (vid, pid, id) in [
            ("0951", "1727", "hyperx-pulsefire-haste-wireless"),
            ("03F0", "0F8F", "hyperx-pulsefire-haste-wireless"),
            ("03F0", "048E", "hyperx-pulsefire-haste-wireless"),
            ("03F0", "028E", "hyperx-pulsefire-haste-wireless"),
            ("0951", "16E2", "hyperx-pulsefire-dart"),
            ("0951", "16E1", "hyperx-pulsefire-dart"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some(id),
                "{vid}:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids(vid, pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("hyperx-pulsefire-wireless"),
                "{vid}:{pid}"
            );
        }

        // XIBERIA DS 接收器（36F9:AA22）与 M7（3554:1111/1112）。
        for (vid, pid, id) in [
            ("36F9", "AA22", "xiberia-ds-receiver"),
            ("3554", "1111", "xiberia-m7"),
            ("3554", "1112", "xiberia-m7"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some(id),
                "{vid}:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids(vid, pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("x7-crociris"),
                "{vid}:{pid}"
            );
            assert_eq!(
                models[id].profile, "x7-crociris",
                "{id}"
            );
        }

        // WOBKEY Rainy98（36B0:3091 接收器 / 3098 线材）复用 Rainy75 V2 被动协议。
        let rainy = models
            .get("wob-rainy98")
            .expect("缺少 wob-rainy98 型号");
        assert_eq!(rainy.label, "WOBKEY Rainy98 键盘");
        assert_eq!(rainy.icon, "keyboard");
        assert_eq!(rainy.profile, "rainy75-v2");
        for pid in ["3091", "3098"] {
            let picked = pick("36B0", pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some("wob-rainy98"),
                "36B0:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("36B0", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("rainy75-v2"),
                "36B0:{pid}"
            );
        }
        assert_eq!(models["rainy75-v2"].profile, "rainy75-v2");
        assert!(
            models["rainy75-v2"]
                .known_ids
                .iter()
                .any(|known| known.vid == "36B0" && known.pid == "3071")
        );
    }
    #[test]
    fn brimdeck_nuphy_models_cover_known_names_and_non_wh80_way() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let nuphy = &profiles["nuphy-io"];
        assert_eq!(nuphy.known_ids.len(), 33);
        assert!(nuphy.request.read_matching);
        for (pid, expected) in [
            ("1026", "nuphy-kick75"),
            ("1027", "nuphy-kick75"),
            ("1028", "nuphy-air75-v3"),
            ("1029", "nuphy-air75-v3"),
            ("102A", "nuphy-air75-v3"),
            ("102B", "nuphy-air65-v3"),
            ("1040", "nuphy-air65-v3"),
            ("1042", "nuphy-air65-v3"),
            ("102C", "nuphy-halo75-lite"),
            ("102D", "nuphy-air100-v3"),
            ("1039", "nuphy-air100-v3"),
            ("103F", "nuphy-air100-v3"),
            ("102E", "nuphy-halo96-lite"),
            ("102F", "nuphy-halo65-lite"),
            ("1030", "nuphy-node75"),
            ("1031", "nuphy-node75"),
            ("1032", "nuphy-node75"),
            ("1033", "nuphy-node75"),
            ("1034", "nuphy-node75"),
            ("1035", "nuphy-node75"),
            ("1036", "nuphy-node-100-lp"),
            ("1037", "nuphy-node-100-lp"),
            ("1038", "nuphy-node-100-lp"),
            ("103A", "nuphy-node-100-lp"),
            ("103B", "nuphy-node-100-lp"),
            ("103C", "nuphy-node-100-lp"),
            ("1043", "nuphy-halo75-v2"),
            ("1044", "nuphy-halo96-v2"),
            ("6139", "nuphy-wh80"),
            ("8F01", "nuphy-wh80"),
            ("A011", "nuphy-wh80"),
            ("8F17", "nuphy-evo75s"),
        ] {
            assert!(
                nuphy
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "19F5" && known.pid == pid),
                "nuphy-io 缺少 19F5:{pid}"
            );
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 NuPhy 型号 {expected}"));
            assert_eq!(model.profile, "nuphy-io", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "19F5" && known.pid == pid),
                "{expected} 应认领 19F5:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("19F5", pid, "", &profiles)
                    .map(|profile| profile.id.as_str()),
                Some("nuphy-io"),
                "19F5:{pid}"
            );
            assert_eq!(
                for_ids("19F5", pid, "", &models).len(),
                1,
                "19F5:{pid} 当前应只落到 {expected}"
            );
            assert_eq!(
                pick("19F5", pid, "", None, "", &models)
                    .selected
                    .map(|model| model.id.as_str()),
                Some(expected),
                "19F5:{pid}"
            );
        }
        for pid in ["1026", "1027", "1028", "1029", "102A", "102B", "1040"] {
            assert!(
                models["nuphy-air65-v3"].known_ids.iter().any(|known| known.pid == pid)
                    || models["nuphy-kick75"].known_ids.iter().any(|known| known.pid == pid)
                    || models["nuphy-air75-v3"].known_ids.iter().any(|known| known.pid == pid),
                "已知型号应覆盖 19F5:{pid}"
            );
        }
        // U1 2620 仍由 Air65 V3 / Node 100 LP 按产品名分流；8F0B 不再归 NuPhy。
        for expected in ["nuphy-air65-v3", "nuphy-node-100-lp"] {
            assert!(for_ids("19F5", "2620", "", &models)
                .iter()
                .any(|model| model.id == expected));
        }
        assert!(!nuphy
            .known_ids
            .iter()
            .any(|known| known.vid == "19F5" && known.pid == "8F0B"));
        // BrimDeck WiredOnly / 排除项不应混入 nuphy-io。
        for pid in [
            "1021", "1022", "1023", "1024", "1025", "103D", "103E", "1041", "1045", "32F5",
            "6100", "6112", "6113", "6120", "6130", "6131", "6132", "6135", "6136", "6138",
            "FE70", "FE71", "FEE0", "904D", "9042", "9052", "904A", "FEBD", "9041", "9040",
            "FD70", "FD20", "FB89", "AF2E", "A00C", "AF36", "AF17", "FF90", "A00B", "FF72",
            "FF36", "FF23", "AF6F", "8F0B",
        ] {
            assert!(
                !nuphy
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "19F5" && known.pid == pid),
                "WiredOnly/排除 PID 19F5:{pid} 不应进入 nuphy-io"
            );
        }
        assert!(!profiles.contains_key("nuphy-s1-lite"));
    }

    #[test]
    fn brimdeck_rk_gcome_and_gravastar_v75_ultra_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let profile = &profiles["rk-gcome"];
        assert_eq!(profile.known_ids.len(), 17);
        assert_eq!(
            profile.request.payload,
            vec![0x00, 0x55, 0x05, 0x00, 0x21, 0x01, 0x20, 0x00, 0x00]
        );
        assert_eq!(profile.request.out_len, Some(65));
        assert_eq!(profile.request.in_len, Some(65));
        assert!(profile.request.read_matching);
        assert_eq!(models["rk-t98-wireless"].profile, "rk-gcome");
        for (pid, expected) in [
            ("8F0B", "rk-t98-wireless"),
            ("A023", "rk-t98-wireless"),
            ("8F1F", "rk-r99"),
            ("8F21", "rk-r99"),
            ("A02C", "rk-r99"),
            ("A043", "rk-r99"),
            ("A045", "rk-r99"),
            ("8F22", "rk-k99"),
            ("A01C", "rk-k99"),
            ("A049", "rk-k99"),
            ("A021", "rk-r87-pro-v2"),
            ("A042", "rk-r98-pro-gt"),
            ("A024", "rk-t87"),
            ("FB8E", "gravastar-mercury-v75-ultra"),
            ("FB96", "gravastar-mercury-v75-ultra"),
            ("FB97", "gravastar-mercury-v75-ultra"),
            ("FB98", "gravastar-mercury-v75-ultra"),
        ] {
            assert!(
                profile
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "19F5" && known.pid == pid),
                "rk-gcome 缺少 19F5:{pid}"
            );
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 G-COME 型号 {expected}"));
            assert_eq!(model.profile, "rk-gcome", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "19F5" && known.pid == pid),
                "{expected} 应认领 19F5:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("19F5", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("rk-gcome"),
                "19F5:{pid}"
            );
            assert_eq!(
                pick("19F5", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "19F5:{pid}"
            );
        }
        // 固定偏移 0x20 的 G-COME 型号全部归属 rk-gcome，且 8F0B 已从 nuphy-io 迁出。
        assert!(!profiles["nuphy-io"]
            .known_ids
            .iter()
            .any(|known| known.vid == "19F5" && known.pid == "8F0B"));
        for model_id in [
            "rk-r99",
            "rk-k99",
            "rk-r87-pro-v2",
            "rk-r98-pro-gt",
            "rk-t87",
            "rk-t98-wireless",
            "gravastar-mercury-v75-ultra",
        ] {
            assert_eq!(models[model_id].profile, "rk-gcome", "{model_id}");
        }
    }

    #[test]
    fn brimdeck_aula_38a6_models_and_shared_receivers_stay_ambiguous() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let x5 = &profiles["aula-x5"];
        let l9 = &profiles["aula-l9"];
        assert_eq!(x5.known_ids.len(), 40);
        assert_eq!(l9.known_ids.len(), 3);
        for pid in ["28FD", "28FB", "2F1E"] {
            assert!(
                l9.known_ids
                    .iter()
                    .any(|known| known.vid == "38A6" && known.pid == pid),
                "aula-l9 应认领 38A6:{pid}"
            );
            assert!(
                !x5.known_ids
                    .iter()
                    .any(|known| known.vid == "38A6" && known.pid == pid),
                "aula-x5 不应抢占 L9 专属 38A6:{pid}"
            );
        }
        for (pid, model_id, profile_id) in [
            ("2F20", "aula-x5", "aula-x5"),
            ("2F18", "aula-v3-max", "aula-x5"),
            ("28F7", "aula-l9-base", "aula-x5"),
            ("2F1E", "aula-l9-ultra-plus", "aula-l9"),
            ("2EE0", "aula-sc800-max", "aula-x5"),
            ("28E7", "aula-sc880-max", "aula-x5"),
            ("28FF", "aula-sc880-ultra", "aula-x5"),
            ("28E8", "aula-x5-max", "aula-x5"),
            ("2F08", "aula-x5-ultra", "aula-x5"),
            ("2F10", "aula-x5-mini", "aula-x5"),
            ("2F0A", "aula-x6-max", "aula-x5"),
            ("2F0E", "aula-x7-max", "aula-x5"),
            ("2F14", "aula-x9-ultra", "aula-x5"),
            ("2EF8", "aula-v5-ultra", "aula-x5"),
            ("2EFA", "aula-v5-max", "aula-x5"),
            ("2EF2", "aula-v9-ultra", "aula-x5"),
            ("2EEE", "aula-v9-ultra-plus", "aula-x5"),
            ("2EFC", "aula-sc900-v2", "aula-x5"),
            ("2EFE", "aula-sc900-v2-pro", "aula-x5"),
            ("2EF4", "aula-sc900-v2-ultra", "aula-x5"),
            ("2EF6", "aula-sc900-v2-master", "aula-x5"),
            ("2EEC", "aula-gt330b-max", "aula-x5"),
            ("2F12", "aula-gt330b-ultra", "aula-x5"),
            ("2EF0", "aula-gt340b-max", "aula-x5"),
            ("2F16", "aula-gt340b-ultra", "aula-x5"),
            ("2EE2", "aula-m9-pro-ultra", "aula-x5"),
            ("2EE6", "aula-m9-pro-max", "aula-x5"),
            ("2EE8", "aula-gt310-ultra", "aula-x5"),
            ("2EEA", "aula-gt310-max", "aula-x5"),
            ("2F00", "aula-g508", "aula-x5"),
            ("2F02", "aula-g298", "aula-x5"),
            ("2F06", "aula-si-a01", "aula-x5"),
            ("28EA", "aula-si-a05", "aula-x5"),
            ("2F1C", "aula-si-a15", "aula-x5"),
            ("2F22", "aula-si-a15-ultra", "aula-x5"),
            ("28FB", "aula-l9", "aula-l9"),
        ] {
            let model = models
                .get(model_id)
                .unwrap_or_else(|| panic!("缺少 AULA 型号 {model_id}"));
            assert_eq!(model.profile, profile_id, "{model_id}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "38A6" && known.pid == pid),
                "{model_id} 应认领 38A6:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("38A6", pid, "", &profiles)
                    .map(|profile| profile.id.as_str()),
                Some(profile_id),
                "38A6:{pid}"
            );
            assert_eq!(
                pick("38A6", pid, "", None, "", &models)
                    .selected
                    .map(|model| model.id.as_str()),
                Some(model_id),
                "38A6:{pid}"
            );
        }
        // 共享接收器必须保留多型号候选，不能由 PID 唯一断言型号。
        for (pid, expected_profile, min_candidates) in [
            ("28F9", "aula-x5", 20usize),
            ("28FD", "aula-l9", 2),
            ("2EE4", "aula-x5", 4),
            ("2F04", "aula-x5", 2),
        ] {
            let candidates = for_ids("38A6", pid, "", &models);
            assert!(
                candidates.len() >= min_candidates,
                "38A6:{pid} 候选应保持共享歧义，实际 {candidates:?}"
            );
            assert!(
                candidates.iter().all(|model| model.profile == expected_profile),
                "38A6:{pid} 候选协议不符: {candidates:?}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("38A6", pid, "", &profiles)
                    .map(|profile| profile.id.as_str()),
                Some(expected_profile),
                "38A6:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::exact_matches("38A6", pid, "", &profiles).len(),
                1,
                "38A6:{pid} 协议归属应唯一"
            );
            assert!(
                pick("38A6", pid, "", None, "", &models).selected.is_none(),
                "38A6:{pid} 共享接收器不应凭空产品串自动选型"
            );
        }
        assert!(crate::battery::profiles::for_ids("38A6", "28E9", "", &profiles)
            .is_some_and(|profile| profile.id == "aula-x5"));
        assert_eq!(
            for_ids("38A6", "28E9", "", &models)
                .into_iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["aula-sc800-max"]
        );
        assert!(for_ids("38A6", "2F1A", "", &models)
            .iter()
            .any(|model| model.id == "aula-kunlun-l5-ultra"));
        // SC380 Pro（258A:0138 520B Feature）与 Neos75（VIA 51 16）不属于 38A6 FFA8。
        for (vid, pid) in [("258A", "0138"), ("258A", "0136"), ("6D66", "8572"), ("1EA7", "4884")] {
            assert!(
                crate::battery::profiles::exact_matches(vid, pid, "", &profiles)
                    .iter()
                    .all(|profile| profile.id != "aula-x5" && profile.id != "aula-l9"),
                "{vid}:{pid} 不应落入 AULA 38A6"
            );
            assert!(
                for_ids(vid, pid, "", &models)
                    .iter()
                    .all(|model| model.profile != "aula-x5" && model.profile != "aula-l9"),
                "{vid}:{pid} 不应扫到 AULA 38A6 型号"
            );
        }
    }

    #[test]
    fn brimdeck_dareu_togran_models_and_receiver_ids_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let profile = &profiles["dareu-togran"];
        assert_eq!(profile.known_ids.len(), 28);
        assert!(profile.request.read_matching);
        assert!(!profile
            .known_ids
            .iter()
            .any(|known| known.vid == "260D" && known.pid == "0078"));
        assert_ne!(
            crate::battery::profiles::for_ids("260D", "0078", "", &profiles)
                .map(|item| item.id.as_str()),
            Some("dareu-togran"),
            "0078 A75 PRO 线材走另一套固件，不应由 dareu-togran 直接查询"
        );
        for (pid, expected) in [
            ("0030", "dareu-z82"),
            ("0037", "dareu-togran-receiver-0037"),
            ("0042", "dareu-ek75pro"),
            ("0043", "dareu-a104"),
            ("0045", "dareu-ek75"),
            ("0046", "dareu-ek75pro"),
            ("0051", "dareu-a98"),
            ("0056", "dareu-a87-pro"),
            ("0060", "dareu-ek87-pro"),
            ("0070", "dareu-z82-pro"),
            ("0101", "dareu-ek75"),
            ("0112", "dareu-a75-pro"),
            ("0136", "dareu-a98-rt"),
            ("0161", "dareu-cool98"),
            ("0178", "dareu-fk98"),
            ("0206", "dareu-a104-pro-8k-v2"),
            ("0210", "dareu-flex87"),
            ("0211", "dareu-togran-receiver-0211"),
            ("1082", "dareu-cm610-pro"),
            ("1129", "dareu-a980-pro-max"),
            ("1130", "dareu-a980pro"),
            ("1131", "dareu-a980pro"),
            ("1147", "dareu-a950-air-togran"),
            ("1148", "dareu-a980pro"),
            ("1150", "dareu-a980-pro-max"),
            ("1151", "dareu-a980-pro-max"),
            ("1166", "dareu-a980pro"),
            ("1169", "dareu-a950-air-togran"),
        ] {
            assert!(
                profile
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "260D" && known.pid == pid),
                "dareu-togran 缺少 260D:{pid}"
            );
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 Dareu 型号 {expected}"));
            assert_eq!(model.profile, "dareu-togran", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "260D" && known.pid == pid),
                "{expected} 应认领 260D:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("260D", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("dareu-togran"),
                "260D:{pid}"
            );
            let candidates = for_ids("260D", pid, "", &models);
            assert_eq!(candidates.len(), 1, "260D:{pid} 应只落到 {expected}");
            assert_eq!(
                pick("260D", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "260D:{pid}"
            );
        }
        assert!(models["dareu-a75-pro"]
            .known_ids
            .iter()
            .any(|known| known.vid == "260D" && known.pid == "0112"));
        assert!(!models["dareu-a75-pro"]
            .known_ids
            .iter()
            .any(|known| known.pid == "0078"));
        assert!(models["dareu-togran-receiver-0037"].label.contains("接收器"));
        assert!(models["dareu-togran-receiver-0211"].label.contains("接收器"));
        assert!(for_ids("260D", "0078", "", &models).is_empty());
    }

    #[test]
    fn brimdeck_shinetek_keyboard_and_mouse_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let keyboard = &profiles["ajazz-ak820-max-plus"];
        assert_eq!(
            keyboard.request.payload,
            vec![0x00, 0xAA, 0x55, 0xCC, 0x33, 0x0E]
        );
        for pid in ["A071", "A143", "A128", "A206", "A207", "A208"] {
            assert!(
                keyboard
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1A2C" && known.pid == pid),
                "ajazz-ak820-max-plus 缺少 1A2C:{pid}"
            );
        }
        for (pid, expected) in [
            ("A071", "langtu-t75"),
            ("A143", "ajazz-ak108-v2"),
            ("A128", "ajazz-ak820"),
            ("A206", "ajazz-ak820-max"),
            ("A207", "ajazz-ak820-max"),
            ("A208", "ajazz-ak820-max"),
        ] {
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 Shinetek 键盘型号 {expected}"));
            assert_eq!(model.profile, "ajazz-ak820-max-plus", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1A2C" && known.pid == pid),
                "{expected} 应认领 1A2C:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("1A2C", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("ajazz-ak820-max-plus"),
                "1A2C:{pid}"
            );
            assert_eq!(
                pick("1A2C", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "1A2C:{pid}"
            );
        }
        // 共享 8FFF 接收器保留所有键盘型号候选；鼠标型号不抢占它。
        let receiver_candidates = for_ids("1A2C", "8FFF", "", &models);
        for expected in [
            "langtu-t75",
            "ajazz-ak108-v2",
            "ajazz-ak820",
            "ajazz-ak820-max",
            "ajazz-ak820-max-plus",
            "attack-shark-x98",
        ] {
            assert!(
                receiver_candidates.iter().any(|model| model.id == expected),
                "1A2C:8FFF 应包含 {expected}: {receiver_candidates:?}"
            );
        }
        assert!(
            receiver_candidates
                .iter()
                .all(|model| model.profile == "ajazz-ak820-max-plus"),
            "1A2C:8FFF 共享接收器候选协议应统一"
        );
        assert_eq!(
            crate::battery::profiles::for_ids("1A2C", "8FFF", "", &profiles)
                .map(|item| item.id.as_str()),
            Some("ajazz-ak820-max-plus")
        );
        assert!(
            pick("1A2C", "8FFF", "", None, "", &models)
                .selected
                .is_none(),
            "1A2C:8FFF 不应唯一断言某个键盘型号"
        );
        let mouse = &profiles["shinetek-mouse"];
        assert_eq!(mouse.known_ids.len(), 3);
        assert_eq!(mouse.request.payload, vec![0x00, 0x08, 0xFD]);
        assert!(mouse.request.read_matching);
        for (pid, expected) in [
            ("9015", "machenike-m7-pro"),
            ("9016", "machenike-m7-pro"),
            ("9018", "machenike-m721"),
        ] {
            assert!(
                mouse
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1A2C" && known.pid == pid),
                "shinetek-mouse 缺少 1A2C:{pid}"
            );
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 Shinetek 鼠标型号 {expected}"));
            assert_eq!(model.profile, "shinetek-mouse", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1A2C" && known.pid == pid),
                "{expected} 应认领 1A2C:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("1A2C", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("shinetek-mouse"),
                "1A2C:{pid}"
            );
            assert_eq!(
                pick("1A2C", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "1A2C:{pid}"
            );
        }
        for model in [&models["machenike-m7-pro"], &models["machenike-m721"]] {
            assert!(
                !model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "1A2C" && known.pid == "8FFF"),
                "{} 不应独占 1A2C:8FFF 共享接收器",
                model.id
            );
        }
    }

    #[test]
    fn brimdeck_iqunix_itx_pro_and_q101_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let itx = &profiles["iqunix-itx-pro"];
        assert_eq!(itx.known_ids.len(), 2);
        assert_eq!(itx.request.payload, vec![0x55, 0x65, 0x01]);
        assert_eq!(itx.match_rule.usage_page, 0xFF90);
        assert_eq!(itx.match_rule.usage, Some(0x0001));
        assert!(itx.request.read_matching);
        let holtek = &profiles["atk-holtek"];
        assert_eq!(holtek.match_rule.usage_page, 0xFF10);
        assert_eq!(holtek.match_rule.usage, Some(0x0001));
        for (pid, expected, profile) in [
            ("60EA", "iqunix-itx-pro", "iqunix-itx-pro"),
            ("771A", "iqunix-itx-pro", "iqunix-itx-pro"),
            ("6CBE", "iqunix-q101", "atk-holtek"),
            ("7D68", "iqunix-q101", "atk-holtek"),
        ] {
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 IQUNIX 型号 {expected}"));
            assert_eq!(model.profile, profile, "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "3869" && known.pid == pid),
                "{expected} 应认领 3869:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("3869", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some(profile),
                "3869:{pid}"
            );
            assert_eq!(
                for_ids("3869", pid, "", &models).len(),
                1,
                "3869:{pid} 应只落到 {expected}"
            );
            assert_eq!(
                pick("3869", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "3869:{pid}"
            );
        }
        assert!(holtek
            .known_ids
            .iter()
            .any(|known| known.vid == "3869" && known.pid == "6CBE"));
        assert!(holtek
            .known_ids
            .iter()
            .any(|known| known.vid == "3869" && known.pid == "7D68"));
        // 原 EV63 键盘仍走 SONiX，不与新增耳机/鼠标冲突。
        for (pid, expected) in [("63E1", "p12-3869-63e1"), ("7C18", "p12-3869-7c18")] {
            assert_eq!(models[expected].profile, "sonix-keyboard");
            assert_eq!(
                crate::battery::profiles::for_ids("3869", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("sonix-keyboard"),
                "3869:{pid}"
            );
        }
    }

    #[test]
    fn brimdeck_gravastar_mice_and_skipped_k98_ids() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let kc = &profiles["gravastar-kc"];
        assert_eq!(kc.known_ids.len(), 6);
        assert_eq!(kc.request.payload, vec![0xB3, 0x06]);
        assert!(kc.match_rule.ignore_usage_page);
        assert!(kc.request.read_matching);
        for (pid, expected) in [
            ("FF1E", "gravastar-s1"),
            ("FF08", "gravastar-s1-pro"),
            ("FF1A", "gravastar-s1-pro"),
            ("FF1C", "gravastar-s1-pro"),
            ("FF1B", "gravastar-r1"),
            ("FF1D", "gravastar-r1"),
        ] {
            assert!(
                kc.known_ids
                    .iter()
                    .any(|known| known.vid == "362D" && known.pid == pid),
                "gravastar-kc 缺少 362D:{pid}"
            );
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 GravaStar 鼠标型号 {expected}"));
            assert_eq!(model.profile, "gravastar-kc", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "362D" && known.pid == pid),
                "{expected} 应认领 362D:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("362D", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("gravastar-kc"),
                "362D:{pid}"
            );
            assert_eq!(
                for_ids("362D", pid, "", &models).len(),
                1,
                "362D:{pid} 应只落到 {expected}"
            );
            assert_eq!(
                pick("362D", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "362D:{pid}"
            );
        }
        for pid in ["FB8E", "FB96", "FB97", "FB98"] {
            assert_eq!(
                pick("19F5", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some("gravastar-mercury-v75-ultra"),
                "19F5:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("19F5", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("rk-gcome"),
                "19F5:{pid}"
            );
        }
        // BrimDeck 明确排除的 S1 Lite/升级设备与无法确认帧格式的 K98 Pro 不收录。
        for (vid, pid) in [("19F5", "B016"), ("19F5", "AF78"), ("372E", "10E5"), ("372E", "10FE")] {
            assert!(
                crate::battery::profiles::exact_matches(vid, pid, "", &profiles).is_empty(),
                "{vid}:{pid} 不应被任何协议认领"
            );
            assert!(for_ids(vid, pid, "", &models).is_empty(), "{vid}:{pid}");
        }
        // 372E:106C 已被 AULA/EWEADN HERO 68 Air 使用；GravaStar 8K 接收器不抢占。
        assert!(
            crate::battery::profiles::exact_matches("372E", "106C", "", &profiles)
                .iter()
                .all(|profile| !profile.id.starts_with("gravastar")),
            "372E:106C 归属冲突时保留现有 AULA/EWEADN"
        );
        assert!(
            for_ids("372E", "106C", "", &models)
                .iter()
                .all(|model| !model.profile.starts_with("gravastar")),
            "372E:106C 不应扫到 GravaStar 型号"
        );
        assert!(for_ids("372E", "106C", "", &models)
            .iter()
            .any(|model| model.id == "aula-hero68-air" || model.id == "eweadn-x98-pro"));
    }

    #[test]
    fn brimdeck_glorious_258a_pro_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let profile = &profiles["glorious-model-o2"];
        assert_eq!(profile.match_rule.usage_page, 0xFFFF);
        assert_eq!(profile.match_rule.usage, None);
        assert_eq!(profile.match_rule.feature_len, Some(65));
        assert_eq!(
            profile.request.payload[..7],
            [0x00, 0x00, 0x00, 0x02, 0x02, 0x00, 0x83]
        );
        for (pid, expected) in [
            ("201B", "glorious-model-o2-pro-258a"),
            ("2035", "glorious-model-o2-pro-258a"),
            ("201C", "glorious-model-d2-pro-258a"),
            ("2034", "glorious-model-d2-pro-258a"),
            ("2036", "glorious-model-d2-pro-258a"),
            ("201A", "glorious-model-d2-pro-258a"),
            ("2033", "glorious-model-o2-258a-wireless"),
        ] {
            let model = models
                .get(expected)
                .unwrap_or_else(|| panic!("缺少 Glorious 型号 {expected}"));
            assert_eq!(model.profile, "glorious-model-o2", "{expected}");
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "258A" && known.pid == pid),
                "{expected} 应认领 258A:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids("258A", pid, "", &profiles)
                    .map(|item| item.id.as_str()),
                Some("glorious-model-o2"),
                "258A:{pid}"
            );
            assert_eq!(
                for_ids("258A", pid, "", &models).len(),
                1,
                "258A:{pid} 应只落到 {expected}"
            );
            assert_eq!(
                pick("258A", pid, "", None, "", &models)
                    .selected
                    .map(|item| item.id.as_str()),
                Some(expected),
                "258A:{pid}"
            );
        }
        for pid in ["201B", "201C", "2035"] {
            assert_eq!(
                crate::battery::profiles::exact_matches("258A", pid, "", &profiles).len(),
                1,
                "258A:{pid} 协议归属应唯一"
            );
            assert!(
                !profiles["glorious-model-wireless"]
                    .known_ids
                    .iter()
                    .any(|known| known.vid == "258A" && known.pid == pid),
                "新 PID 不应再重复登记到 glorious-model-wireless"
            );
        }
        assert_eq!(
            models["glorious-model-o2-pro-258a"].label,
            "奥丁 Glorious Model O 2 PRO 4K/8K 鼠标"
        );
    }

    #[test]
    fn xbox_elite_channel_models_resolve_by_pid() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for (pid, id, label) in [
            ("02E3", "xbox-elite-series-1", "微软 Xbox 精英手柄 1 代"),
            ("0B00", "xbox-elite-series-2", "微软 Xbox 精英手柄 2 代"),
            ("0B05", "xbox-elite-series-2", "微软 Xbox 精英手柄 2 代"),
        ] {
            let picked = pick("045E", pid, "", None, "", &models);
            let selected = picked
                .selected
                .unwrap_or_else(|| panic!("045E:{pid} 应命中 {id}"));
            assert_eq!(selected.id, id, "045E:{pid}");
            assert_eq!(selected.label, label, "045E:{pid}");
            assert_eq!(selected.profile, "wgi", "045E:{pid}");
            assert!(
                crate::battery::profiles::for_ids("045E", pid, "", &profiles).is_none(),
                "045E:{pid} 应归 WGI 系统通道而非 HID 协议"
            );
        }
        for pid in ["028E", "02EA", "02FD", "0B12", "0B13"] {
            assert!(
                pick("045E", pid, "", None, "", &models).selected.is_none(),
                "普通 Xbox 手柄 045E:{pid} 不应套精英型号"
            );
        }
    }

    #[test]
    fn brimdeck_batch_models_have_unique_labels_and_profiles() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let mut labels = HashSet::new();
        for model in models.values() {
            let channel_profile = matches!(model.profile.as_str(), "wgi" | "xinput");
            assert!(
                channel_profile || profiles.contains_key(&model.profile),
                "型号 {} 的协议 {} 不存在",
                model.id,
                model.profile
            );
            assert!(
                labels.insert(model.label.as_str()),
                "重复型号标签 {}",
                model.label
            );
            assert!(!model.known_ids.is_empty(), "型号 {} 缺少 known_ids", model.id);
        }
        for id in ["rk-gcome", "shinetek-mouse", "iqunix-itx-pro", "gravastar-kc"] {
            let profile = profiles
                .get(id)
                .unwrap_or_else(|| panic!("缺少新协议 {id}"));
            assert!(!profile.known_ids.is_empty(), "{id} 应有 known_ids");
            let mut seen = HashSet::new();
            for known in &profile.known_ids {
                assert!(
                    seen.insert((known.vid.as_str(), known.pid.as_str())),
                    "{id} 重复登记 {}:{}",
                    known.vid,
                    known.pid
                );
                let owners = crate::battery::profiles::exact_matches(&known.vid, &known.pid, "", &profiles);
                assert_eq!(
                    owners.len(),
                    1,
                    "{}:{} 协议归属不唯一: {:?}",
                    known.vid,
                    known.pid,
                    owners.iter().map(|item| item.id.as_str()).collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn skn_via_models_use_qmk_via_and_rainy75_claims_cable() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        for id in [
            "p12-362d-1310",
            "p12-362d-1313",
            "p12-362d-1316",
            "p12-362d-1329",
            "p12-362d-132b",
            "p12-362d-150c",
        ] {
            assert_eq!(models[id].profile, "skn-qmk-via", "{id}");
        }
        assert_eq!(
            pick("362D", "1313", "", None, "QingLong 4.0", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("p12-362d-1313")
        );
        assert!(!models.contains_key("p12-362d-d101"));
        assert!(crate::battery::profiles::for_ids("362D", "D101", "", &profiles).is_none());
        for pid in ["5088", "5055"] {
            assert!(
                models["rainy75-keyboard"]
                    .known_ids
                    .iter()
                    .any(|k| k.vid == "320F" && k.pid == pid)
            );
            assert!(
                models["wob-wave75"]
                    .known_ids
                    .iter()
                    .any(|k| k.vid == "320F" && k.pid == pid)
            );
        }
        assert_eq!(
            pick("320F", "5055", "", None, "Rainy 75", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("rainy75-keyboard")
        );
        assert_eq!(
            pick("320F", "5055", "", None, "Wave75", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("wob-wave75")
        );
        assert_eq!(
            pick("320F", "5088", "", None, "Wireless Gaming Keyboard", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("rainy75-keyboard")
        );
    }

    #[test]
    fn mchose_a5_v3_and_k7_v2_use_0x4d_profile_and_4042_stays_shared() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        assert!(profiles.contains_key("mchose-v2-protocol"));
        assert!(!models.contains_key("mchose-v2-protocol"));

        let a5 = &models["mchose-a5-v3"];
        assert_eq!(a5.profile, "mchose-a7-v3");
        for (vid, pid) in [
            ("3837", "1014"),
            ("3837", "1018"),
            ("3837", "4035"),
            ("3837", "4042"),
            ("3837", "4026"),
            ("3837", "4034"),
        ] {
            assert!(
                a5.known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid == pid),
                "A5 V3 缺少 {vid}:{pid}"
            );
            assert_eq!(
                crate::battery::profiles::for_ids(vid, pid, "", &profiles)
                    .map(|profile| profile.id.as_str()),
                Some("mchose-a7-v3"),
                "{vid}:{pid}"
            );
        }

        let k7 = &models["mchose-k7-v2"];
        assert_eq!(k7.profile, "mchose-a7-v3");
        for (vid, pid) in [
            ("3837", "1014"),
            ("3837", "1018"),
            ("3837", "403B"),
            ("3837", "4027"),
            ("3837", "403C"),
            ("3837", "4028"),
        ] {
            assert!(
                k7.known_ids
                    .iter()
                    .any(|known| known.vid == vid && known.pid == pid),
                "K7 V2 缺少 {vid}:{pid}"
            );
        }

        for (pid, product, expected) in [
            ("1014", "MCHOSE A5 V3", Some("mchose-a5-v3")),
            ("1018", "MCHOSE A5 V3 Pro", Some("mchose-a5-v3")),
            ("1014", "MCHOSE K7 V2", Some("mchose-k7-v2")),
            ("1018", "MCHOSE A7 V3 Pro", Some("mchose-a7-v3-pro")),
            ("1018", "MCHOSE A7 V3 Ultra+", Some("mchose-a7-v3-ultra")),
            ("1018", "", None),
        ] {
            let picked = pick("3837", pid, "", None, product, &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                expected,
                "3837:{pid} product {product:?}"
            );
        }
        assert!(
            for_ids("3837", "1018", "", &models)
                .iter()
                .any(|model| model.id == "mchose-a5-v3")
        );
        assert!(
            for_ids("3837", "1018", "", &models)
                .iter()
                .any(|model| model.id == "mchose-k7-v2")
        );

        // 3837:4042 同时是 G3 V2 Pro 有线（FF01:0010）和 A5 V3 Ultra 本体（FF01:0001）：
        // 两套型号都保留，按产品名/界面 usage 分流，互不抢占。
        for product in ["MCHOSE A5 V3 Ultra", "MCHOSE A5 V3 Pro"] {
            assert_eq!(
                pick("3837", "4042", "", None, product, &models)
                    .selected
                    .map(|model| model.id.as_str()),
                Some("mchose-a5-v3"),
                "{product}"
            );
        }
        assert_eq!(
            pick("3837", "4042", "", None, "MCHOSE G3 V2 Pro", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("mchose-g3-v2-pro")
        );
        assert!(
            pick("3837", "4042", "", None, "", &models)
                .selected
                .is_none()
        );
        let candidates = for_ids("3837", "4042", "", &models);
        assert!(candidates.iter().any(|model| model.id == "mchose-a5-v3"));
        assert!(candidates.iter().any(|model| model.id == "mchose-g3-v2-pro"));
        let owners = crate::battery::profiles::exact_matches("3837", "4042", "", &profiles);
        assert!(owners.iter().any(|profile| profile.id == "mchose-a7-v3"));
        assert!(owners.iter().any(|profile| profile.id == "mchose-gmouse"));
        assert_eq!(
            models["mchose-g3-v2-pro"].profile, "mchose-gmouse",
            "既有 G3 V2 Pro 映射不得被抢"
        );
    }

    #[test]
    fn myfinder_43ea590_models_select_by_product_without_stealing_shared_pids() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);
        let vk87 = &models["p12g-rongyuan-keyboard-374a-a272"];
        assert_eq!(vk87.label, "瓦尔基里 Valkyrie VK 87 Max V2 键盘");
        assert_eq!(vk87.vendor, "瓦尔基里 Valkyrie");
        assert_eq!(vk87.icon, "keyboard");
        assert_eq!(vk87.profile, "rongyuan-keyboard");
        assert_eq!(
            pick("374A", "A272", "", None, "VK 87 Max V2", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("p12g-rongyuan-keyboard-374a-a272")
        );
        assert_eq!(
            pick("374A", "A281", "", None, "VK 99 Max V2", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("p12g-rongyuan-keyboard-374a-a281")
        );

        let langtu = &models["langtu-t87-2g4"];
        assert_eq!(langtu.label, "狼途 LANGTU T87 2.4G 键盘");
        assert_eq!(langtu.profile, "langtu-t87-2g4");
        assert_eq!(
            pick("0C45", "FEFE", "", None, "Langtu T87-2.4G", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("langtu-t87-2g4")
        );
        assert_eq!(
            pick("0C45", "FEFE", "", None, "EWEADN X87 Pro", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("eweadn-x87-pro")
        );
        assert!(
            pick("0C45", "FEFE", "", None, "", &models).selected.is_none(),
            "共享 PID 且协议不同，未知产品串必须手选"
        );

        let dock = &models["rapoo-vpr8-dock-145a"];
        assert_eq!(dock.label, "雷柏 Rapoo VPR8 RT MASTER 底座（24AE:145A）");
        assert_eq!(dock.profile, "rapoo-vpr8-dock-passive");
        assert_eq!(
            pick("24AE", "145A", "", None, "", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("rapoo-vpr8-dock-145a")
        );
        assert_eq!(
            pick("24AE", "1410", "", None, "VT0", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("rapoo-vt0")
        );

        let eweadn = &models["eweadn-8k-3554"];
        assert_eq!(eweadn.label, "前行者 EWEADN S9 V2 Master 鼠标");
        assert_eq!(eweadn.profile, "scyrox-8k-eweadn-8k");
        assert_eq!(eweadn.products, vec!["eweadn 8k"]);
        assert!(
            eweadn.keywords.contains("s9 v2 master")
                && eweadn.keywords.contains("s9 pro v2")
                && eweadn.keywords.contains("s9 ultra v2"),
            "{}",
            eweadn.keywords
        );
        assert!(eweadn.matches_product("EWEADN 8K"));
        assert!(
            !eweadn.matches_product("前行者 EWEADN S9 PRO V2"),
            "产品串门控保持精确，S9 只是搜索别名"
        );
        assert_eq!(
            pick("3554", "F517", "", None, "EWEADN 8K", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("eweadn-8k-3554")
        );
        assert_eq!(
            pick("3554", "F517", "", None, "Scyrox V8S Turbo 8K", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("scyrox-v8s-turbo-8k")
        );
        assert!(
            pick("3554", "F517", "", None, "", &models).selected.is_none(),
            "同 PID 多协议型号未知产品串不得盲选"
        );
        assert!(for_ids("3554", "F517", "", &models)
            .iter()
            .any(|model| model.id == "scyrox-8k"));
    }

    #[test]
    fn octans_20261227_models_resolve_to_new_profiles() {
        let (profile_table, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profile_table);

        for (vid, pid, product, expected) in [
            ("05AC", "024F", "FL-ESPORTS CMK98", "fl-esports-cmk98"),
            ("05AC", "024F", "FL-ESPORTS CMK98 Pro", "fl-esports-cmk98-pro"),
            ("05AC", "024F", "FL-ESPORTS FL980 V2", "fl-esports-fl980-v2"),
            ("05AC", "024F", "FL-ESPORTS FL980 V2 Pro", "fl-esports-fl980-v2-pro"),
            ("05AC", "024F", "FL-ESPORTS FL750", "fl-esports-fl750"),
            ("3151", "4011", "FL-ESPORTS CMK75", "fl-esports-cmk75"),
            ("17EF", "60E6", "Legion M600", "lenovo-legion-m600"),
            ("17EF", "6135", "Legion M600s", "lenovo-legion-m600s"),
            ("17EF", "6138", "Legion M600s Qi", "lenovo-legion-m600s-qi"),
            ("379A", "0CF0", "LEOBOG M9", "lingbao-m9"),
            ("379A", "0CF0", "LEOBOG M9 Pro", "lingbao-m9-pro"),
            ("413D", "2104", "ZD Ultimate Legend", "zd-ultimate-legend"),
            ("20BC", "5155", "BETOP KP40", "beitong-kp40a-batch"),
            ("20BC", "5146", "BETOP KP40A", "beitop-kp40a"),
            ("35BB", "A24A", "HECATE G2 MAX Standard", "hecate-g2-max-standard"),
            ("35BB", "A22F", "HECATE GX07 ULTRA", "hecate-gx07-ultra"),
            ("32C2", "0027", "Inphic IN7 Pro", "inphic-in7-pro"),
            ("362D", "D028", "JamesDonkey RSR5S", "jamesdonkey-rsr5s"),
        ] {
            let picked = pick(vid, pid, "", None, product, &models);
            let model = picked
                .selected
                .unwrap_or_else(|| panic!("{vid}:{pid} {product} 未被选中"));
            assert_eq!(model.id, expected, "{vid}:{pid} {product}");
        }

        for (vid, pid, profile) in [
            ("05AC", "024F", "fl-esports-kb-fb"),
            ("17EF", "60E6", "lenovo-legion-m600"),
            ("17EF", "6135", "lenovo-legion-m600s"),
            ("17EF", "6133", "lenovo-legion-m600s"),
            ("379A", "0CF0", "lingbao-m9-passive"),
            ("093A", "522C", "lingbao-m9-passive"),
            ("413D", "2104", "zd-ultimate-legend"),
            ("20BC", "5155", "beitong-kp40a"),
            ("20BC", "5145", "beitong-kp40a"),
            ("35BB", "A24A", "hecate-headset-ff02"),
            ("35BB", "A249", "hecate-headset-ff02"),
            ("35BB", "A22F", "hecate-headset-ff02"),
            ("35BB", "D019", "compx-report8"),
            ("35BB", "D018", "compx-report8"),
            ("362D", "D028", "jamesdonkey-rsr5s"),
            ("362D", "D204", "jamesdonkey-rsr5s"),
            ("369B", "0044", "thunderobot-ml903"),
            ("369B", "0043", "thunderobot-ml903"),
        ] {
            let matched: Vec<&str> =
                crate::battery::profiles::exact_matches(vid, pid, "", &profile_table)
                    .into_iter()
                    .map(|entry| entry.id.as_str())
                    .collect();
            assert!(
                matched.contains(&profile),
                "{vid}:{pid} 应由 {profile} 认领，实际 {matched:?}"
            );
        }

        assert_eq!(
            models["fl-esports-cmk98-pro"].profile,
            "fl-esports-kb-fb"
        );
        assert_eq!(models["lenovo-legion-m600s-qi"].profile, "lenovo-legion-m600s");
        assert_eq!(
            models["hecate-g2-max-standard"].known_ids[0].wired_pid,
            "A249"
        );
        assert_eq!(models["inphic-in7-pro"].profile, "havit-dexp-ff0f");
        assert_eq!(models["jamesdonkey-rsr5s"].profile, "jamesdonkey-rsr5s");
        assert_eq!(models["beitop-kp40a"].profile, "beitong-kp40a");
        assert_eq!(models["beitop-kp40a"].known_ids[0].pid, "5146");
        assert_eq!(models["beitop-kp40a"].known_ids[0].wired_pid, "5145");
    }

    #[test]
    fn brimdeck_and_other_20261228_models_resolve() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        let by_profile = |profile: &str| {
            models
                .values()
                .filter(|model| model.profile == profile)
                .count()
        };
        assert_eq!(by_profile("mchose-qhw-wired"), 2);
        assert_eq!(by_profile("aula-v9pro-plus"), 1);
        assert_eq!(by_profile("sonix-f99-max"), 1);
        assert_eq!(by_profile("sonix-f87-prov2d"), 1);
        assert_eq!(by_profile("rongyuan-5026"), 2);
        assert_eq!(by_profile("rongyuan-ext"), 68);

        for (vid, pid, product, expected) in [
            ("3837", "2025", "G98 V3", "mchose-g98-v3-wired"),
            ("3837", "2023", "K87 V3", "mchose-k87-v3-wired"),
            ("320F", "22BA", "AULA-V9Pro+", "aula-v9-pro-plus"),
            ("05AC", "024F", "F99 MAX Dongle", "aula-f99-max"),
            ("0C45", "FEFE", "AULA F87ProV2D Dongle", "aula-f87-pro-v2d"),
            ("B6A4", "40C1", "SC580 EVO", "aula-sc580-evo"),
            ("0B05", "1E32", "ROG HARP E II ACE MINI", "asus-rog-harpe-ii-ace-mini"),
            ("3434", "D060", "Keychron M6", "keychron-m6-d060"),
            ("362D", "FF09", "RIDLAG Owl X 8K", "ridlag-owl-x-8k"),
            ("36F9", "F039", "S21GS", "xiberia-s21gs-f039"),
            ("36F9", "C009", "XIBERIA K03S", "xiberia-k03s-actions"),
            ("36F9", "F009", "CROCIRIS T7 GT", "xiberia-t7-gt-f009"),
            ("36F9", "F027", "XIBERIA K03S V2 PRO", "xiberia-k03s-v2-pro"),
            ("10D6", "4801", "XIBERIA K03S", "xiberia-k03s-10d6-4801"),
            ("3151", "5026", "Veekos Shine 60", "veekos-shine60"),
            ("3151", "4007", "", "rongyuan-ext-3151-4007"),
            ("3151", "5029", "IROK MG68 ACE", "rongyuan-ext-3151-5029"),
            ("39AB", "9019", "", "rongyuan-ext-39ab-9019"),
            ("260D", "1135", "", "p12-260d-1135"),
            ("260D", "1163", "", "p12-260d-1163"),
            ("260D", "1238", "", "p12-260d-1238"),
            ("260D", "1246", "", "p12-260d-1246"),
            ("260D", "1258", "", "p12-260d-1258"),
            ("260D", "1333", "", "p12-260d-1333"),
            ("391D", "1023", "Dragonfly 3 Turbo", "vgn-dragonfly-3-turbo"),
            ("391D", "1045", "Dragonfly 3 RT+", "vgn-dragonfly-3-rt-plus"),
            ("1038", "183A", "Aerox 3", "steelseries-aerox-3-gen1"),
            ("1915", "AE13", "", "p12b-ninjutso-sora-v2-1915-ae8a"),
            ("1915", "AE15", "", "p12b-ninjutso-sora-v2-1915-ae8a"),
            ("260D", "1117", "", "dareu-a950-pro-mg"),
        ] {
            assert_eq!(
                pick(vid, pid, "", None, product, &models)
                    .selected
                    .map(|model| model.id.as_str()),
                Some(expected),
                "{vid}:{pid} {product}"
            );
        }

        for (vid, pid, expected_model, expected_profile) in [
            ("362D", "FF09", "ridlag-owl-x-8k", "skn-qinglong"),
            ("1038", "183A", "steelseries-aerox-3-gen1", "steelseries-aerox-wireless"),
            ("260D", "1117", "dareu-a950-pro-mg", "dareu-a950-air"),
            ("1915", "AE13", "p12b-ninjutso-sora-v2-1915-ae8a", "ninjutso-sora-v2"),
            ("1915", "AE15", "p12b-ninjutso-sora-v2-1915-ae8a", "ninjutso-sora-v2"),
        ] {
            let found = for_ids(vid, pid, "", &models);
            assert!(
                found
                    .iter()
                    .any(|model| model.id == expected_model && model.profile == expected_profile),
                "{vid}:{pid} -> {expected_model}/{expected_profile}"
            );
        }
    }

    #[test]
    fn plan19_new_devices_select_expected_models() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        // 设备列表显示名：中英文品牌 + 中文品类；VXE 归并到既有「威界 VXE」。
        for (id, label, vendor) in [
            ("aula-f99-nonpro", "狼蛛 AULA F99 普通版 键盘", "狼蛛 AULA"),
            ("melgeek-made90-pw", "蜜氪 MelGeek MADE90 PW 键盘", "蜜氪 MelGeek"),
            ("gamepower-ultima", "GamePower ULTIMA 耳机", "GamePower"),
            (
                "g-wolves-fenrir-pro-8k-wired",
                "游狼 G-Wolves Fenrir Pro 8K Wireless Mouse-RS 鼠标（有线）",
                "游狼 G-Wolves",
            ),
            ("betop-kp20-eb", "北通 BETOP 鲲鹏 20 EB 手柄", "北通 BETOP"),
            ("lunafury-type33evo", "Lunafury TYPE33EVO 鼠标", "Lunafury"),
            ("pwnage-stormbreaker-v2", "PWNage StormBreaker V2 鼠标", "PWNage"),
            ("pwnage-stormbreaker-v3", "PWNage StormBreaker V3 鼠标", "PWNage"),
            ("pwnage-vanta", "PWNage Vanta 鼠标", "PWNage"),
            (
                "skullcandy-crusher-plyr-720x",
                "骷髅头 Skullcandy Crusher PLYR 720X 耳机",
                "骷髅头 Skullcandy",
            ),
            (
                "skullcandy-slyr-xbox",
                "骷髅头 Skullcandy SLYR Xbox 耳机",
                "骷髅头 Skullcandy",
            ),
            (
                "skullcandy-slyr-ps",
                "骷髅头 Skullcandy SLYR PS 耳机",
                "骷髅头 Skullcandy",
            ),
            ("vxe-v87", "威界 VXE V87 2.4G 键盘", "威界 VXE"),
        ] {
            assert_eq!(models[id].label, label, "{id} 显示名");
            assert_eq!(models[id].vendor, vendor, "{id} 品牌");
        }

        // AULA F99 非 Pro / Pro 按型号码 164 / 344 分流。
        let nonpro = pick("3554", "FA09", "", Some(164), "", &models);
        assert_eq!(
            nonpro.selected.map(|model| model.id.as_str()),
            Some("aula-f99-nonpro")
        );
        assert_eq!(models["aula-f99-nonpro"].profile, "aula-f99-nonpro");
        assert_eq!(models["aula-f99-nonpro"].model_code, Some(164));
        let pro = pick("3554", "FA09", "", Some(344), "", &models);
        assert_eq!(pro.selected.map(|model| model.id.as_str()), Some("aula-f99"));

        // VXE V87 2.4G dongle 按产品串严格匹配，不扩大到所有 FA09。
        let vxe = pick("3554", "FA09", "", None, "VXE V87 2.4G dongle", &models);
        assert_eq!(vxe.selected.map(|model| model.id.as_str()), Some("vxe-v87"));
        assert_eq!(models["vxe-v87"].profile, "mchose-kb");
        let other = pick("3554", "FA09", "", None, "2.4G Wireless Receiver", &models);
        assert_ne!(other.selected.map(|model| model.id.as_str()), Some("vxe-v87"));

        for (vid, pid, expected_model, expected_profile) in [
            ("1B1C", "0A73", "corsair-hs80-rgb-wireless", "corsair-bragi"),
            ("9886", "0050", "astro-a30", "astro-a30-f2"),
            ("9886", "004F", "astro-a30", "astro-a30-f2"),
            ("34F0", "5320", "skullcandy-crusher-plyr-720x", "audeze-maxwell"),
            ("34F0", "3311", "skullcandy-plyr", "audeze-maxwell"),
            ("34F0", "3221", "skullcandy-slyr-xbox", "audeze-maxwell"),
            ("34F0", "3223", "skullcandy-slyr-ps", "audeze-maxwell"),
            ("3662", "2001", "pwnage-stormbreaker-v2", "feature-0x83-generic"),
            ("3662", "2002", "pwnage-stormbreaker-v2", "feature-0x83-generic"),
            ("3662", "2003", "p12b-feature-0x83-generic-3662-2004", "feature-0x83-generic"),
            ("3662", "2004", "p12b-feature-0x83-generic-3662-2004", "feature-0x83-generic"),
            ("3662", "2005", "p12b-feature-0x83-generic-3662-2006", "feature-0x83-generic"),
            ("3662", "2006", "p12b-feature-0x83-generic-3662-2006", "feature-0x83-generic"),
            ("3662", "2007", "pwnage-stormbreaker-v3", "feature-0x83-generic"),
            ("3662", "2008", "pwnage-stormbreaker-v3", "feature-0x83-generic"),
            ("3662", "200A", "pwnage-vanta", "feature-0x83-generic"),
            ("3662", "200B", "pwnage-vanta", "feature-0x83-generic"),
            ("3662", "2011", "pwnage-symm-3", "compx-report8"),
            ("3662", "2012", "pwnage-symm-3", "compx-report8"),
            ("33E4", "3619", "g-wolves-fenrir-pro-8k-wired", "g-wolves-3619-wired"),
            ("20BC", "5191", "betop-kp20-eb", "betop-kp20-eb"),
            ("3854", "0303", "melgeek-made90-pw", "melgeek-made90-pw"),
            ("0600", "036C", "gamepower-ultima", "gamepower-ultima"),
            ("373E", "0054", "lunafury-type33evo", "lunafury-type33evo"),
            ("373E", "0084", "lunafury-type33evo", "lunafury-type33evo"),
        ] {
            let picked = pick(vid, pid, "", None, "", &models);
            assert_eq!(
                picked.selected.map(|model| model.id.as_str()),
                Some(expected_model),
                "{vid}:{pid}"
            );
            assert_eq!(
                models[expected_model].profile, expected_profile,
                "{vid}:{pid}"
            );
        }
    }

    #[test]
    fn shared_pid_keyboard_models_match_receiver_product_strings() {
        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = load(&profiles);

        let akko = pick("25A7", "2420", "", None, "2.4G Wireless Device", &models);
        assert_eq!(
            akko.selected.map(|model| model.id.as_str()),
            Some("akko-royalaxe-2g4-kb")
        );
        assert_eq!(akko.candidates.len(), 4);

        let specific = pick("25A7", "2420", "", None, "ROYALAXE Y98", &models);
        assert_eq!(
            specific.selected.map(|model| model.id.as_str()),
            Some("royalaxe-y98")
        );

        let monsgeek = pick("3151", "5038", "", None, "2.4G Wireless Keyboard", &models);
        assert_eq!(
            monsgeek.selected.map(|model| model.id.as_str()),
            Some("akko-monsgeek-2g4-kb")
        );
    }
}
