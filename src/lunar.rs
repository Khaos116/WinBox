//! 农历、节气、节日与节假日数据。
use std::collections::HashMap;

use chinese_lunisolar_calendar::{LunisolarDate, SolarDate};
use chinese_variant::ChineseVariant;
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::sysutil::exe_dir;

const TERMS: [&str; 24] = [
    "春分", "清明", "谷雨", "立夏", "小满", "芒种", "夏至", "小暑", "大暑", "立秋", "处暑", "白露",
    "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至", "小寒", "大寒", "立春", "雨水", "惊蛰",
];

/// 公历日期 0 时 (UTC) 的儒略日。
fn julian_day(y: i32, m: u32, d: u32) -> f64 {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let a = (y as f64 / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y as f64 + 4716.0)).floor() + (30.6001 * (m as f64 + 1.0)).floor() + d as f64 + b
        - 1524.5
}

/// 太阳视黄经（度，0..360），Meeus 低精度公式，误差约 0.01°。
fn sun_longitude(jd_tt: f64) -> f64 {
    let t = (jd_tt - 2451545.0) / 36525.0;
    let l0 = 280.46646 + 36000.76983 * t + 0.0003032 * t * t;
    let m = (357.52911 + 35999.05029 * t - 0.0001537 * t * t).to_radians();
    let c = (1.914602 - 0.004817 * t - 0.000014 * t * t) * m.sin()
        + (0.019993 - 0.000101 * t) * (2.0 * m).sin()
        + 0.000289 * (3.0 * m).sin();
    let omega = (125.04 - 1934.136 * t).to_radians();
    let lambda = l0 + c - 0.00569 - 0.00478 * omega.sin();
    lambda.rem_euclid(360.0)
}

/// 北京时间某日 0 时对应的 TT 儒略日（含 ΔT ≈ 69 秒）。
fn jd_tt_beijing_midnight(d: NaiveDate) -> f64 {
    julian_day(d.year(), d.month(), d.day()) - 8.0 / 24.0 + 69.0 / 86400.0
}

/// 若该日为节气日，返回节气名。
pub fn solar_term(d: NaiveDate) -> Option<&'static str> {
    let next = d.succ_opt()?;
    let a = sun_longitude(jd_tt_beijing_midnight(d));
    let b = sun_longitude(jd_tt_beijing_midnight(next));
    let ia = (a / 15.0).floor() as i32;
    let ib = (b / 15.0).floor() as i32;
    if ia == ib {
        None
    } else {
        Some(TERMS[(ib.rem_euclid(24)) as usize])
    }
}

pub struct LunarInfo {
    pub year_text: String,
    pub month: String,
    pub day: String,
    pub is_first_day: bool,
    pub leap: bool,
}

pub fn lunar_of(d: NaiveDate) -> Option<LunarInfo> {
    let solar = SolarDate::from_date(d).ok()?;
    let ls = LunisolarDate::from_solar_date(solar).ok()?;
    let month = ls.to_lunar_month();
    let day = ls.to_lunar_day();
    Some(LunarInfo {
        year_text: ls.to_lunar_year().to_str().to_string(),
        month: month.to_str(ChineseVariant::Simple).to_string(),
        day: day.to_str().to_string(),
        is_first_day: day.to_u8() == 1,
        leap: month.is_leap_month(),
    })
}

/// 传统节日（基于农历）。
pub fn lunar_festival(d: NaiveDate) -> Option<&'static str> {
    let solar = SolarDate::from_date(d).ok()?;
    let ls = LunisolarDate::from_solar_date(solar).ok()?;
    let m = ls.to_lunar_month();
    if m.is_leap_month() {
        return None;
    }
    let md = (m.to_u8(), ls.to_lunar_day().to_u8());
    // 除夕：次日为正月初一
    if let Some(next) = d.succ_opt() {
        if let Some(n) = lunar_of(next) {
            if n.is_first_day && !n.leap && n.month.starts_with('正') {
                return Some("除夕");
            }
        }
    }
    Some(match md {
        (1, 1) => "春节",
        (1, 15) => "元宵节",
        (5, 5) => "端午节",
        (7, 7) => "七夕",
        (7, 15) => "中元节",
        (8, 15) => "中秋节",
        (9, 9) => "重阳节",
        (12, 8) => "腊八节",
        _ => return None,
    })
}

/// 公历纪念日。
pub fn solar_festival(d: NaiveDate) -> Option<&'static str> {
    Some(match (d.month(), d.day()) {
        (1, 1) => "元旦",
        (2, 14) => "情人节",
        (3, 8) => "妇女节",
        (5, 1) => "劳动节",
        (5, 4) => "青年节",
        (6, 1) => "儿童节",
        (7, 1) => "建党节",
        (8, 1) => "建军节",
        (9, 10) => "教师节",
        (10, 1) => "国庆节",
        (12, 25) => "圣诞节",
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DayMark {
    None,
    /// 放假
    Off,
    /// 调休上班
    Work,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct HolidayYear {
    #[serde(default)]
    pub off: Vec<String>,
    #[serde(default)]
    pub work: Vec<String>,
}

#[derive(Default, Clone)]
pub struct Holidays {
    years: HashMap<i32, HolidayYear>,
    pub from_file: bool,
}

impl Holidays {
    /// 优先读取同目录 `holidays.json`；不存在则回退到按法定节日推算。
    pub fn load() -> Self {
        let path = exe_dir().join("holidays.json");
        if let Some(map) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, HolidayYear>>(&s).ok())
        {
            let years = map
                .into_iter()
                .filter_map(|(k, v)| k.parse::<i32>().ok().map(|y| (y, v)))
                .collect();
            return Self {
                years,
                from_file: true,
            };
        }
        Self::default()
    }

    pub fn mark(&self, d: NaiveDate) -> DayMark {
        let key = d.format("%Y-%m-%d").to_string();
        if let Some(y) = self.years.get(&d.year()) {
            if y.work.contains(&key) {
                return DayMark::Work;
            }
            if y.off.contains(&key) {
                return DayMark::Off;
            }
            return DayMark::None;
        }
        // 内置回退：仅标注法定节日当天，不含调休安排。
        if statutory_rest(d) {
            DayMark::Off
        } else {
            DayMark::None
        }
    }
}

/// 法定节日当天（不含调休），由农历与节气推算，无需外部数据。
fn statutory_rest(d: NaiveDate) -> bool {
    if matches!(
        (d.month(), d.day()),
        (1, 1) | (5, 1) | (5, 2) | (10, 1) | (10, 2) | (10, 3)
    ) {
        return true;
    }
    if solar_term(d) == Some("清明") {
        return true;
    }
    if let Some(f) = lunar_festival(d) {
        if matches!(f, "除夕" | "春节" | "端午节" | "中秋节") {
            return true;
        }
    }
    if let Some(l) = lunar_of(d) {
        if !l.leap && l.month.starts_with('正') && matches!(l.day.as_str(), "初二" | "初三") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_and_lunar_match_known_dates() {
        // 2026-02-17 为丙午年正月初一（春节）
        let spring = NaiveDate::from_ymd_opt(2026, 2, 17).unwrap();
        let l = lunar_of(spring).unwrap();
        assert!(l.is_first_day, "正月初一判定失败: {} {}", l.month, l.day);
        assert_eq!(lunar_festival(spring), Some("春节"));
        // 2025-12-21 冬至
        assert_eq!(
            solar_term(NaiveDate::from_ymd_opt(2025, 12, 21).unwrap()),
            Some("冬至")
        );
        // 2026-04-05 清明
        assert_eq!(
            solar_term(NaiveDate::from_ymd_opt(2026, 4, 5).unwrap()),
            Some("清明")
        );
    }
}
