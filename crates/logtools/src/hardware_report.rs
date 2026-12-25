//! hardware_report — 飞行硬件报告 / 参数集提取（对标 ArduPilot WebTools HardwareReport）。
//!
//! ## 来源、许可与修改说明
//!
//! 算法与判定口径移植/改写自 ArduPilot WebTools（GPL-3.0-only）上游 commit 6a1e594：
//! - HardwareReport/HardwareReport.js：load_log、get_version_and_board（在 Libraries/LogHelpers.js）、
//!   load_params / load_ins / load_compass / load_baro / load_airspeed / load_gps / load_rangefinder /
//!   load_flow / load_viso / update_pos_plot / load_can / show_vehicle / show_outputs /
//!   load_waypoints / save_*_parameters；
//! - Libraries/Param_Helpers.js（get_param_download_text、param_to_string、参数名规则）；
//! - Libraries/DecodeDevID.js（DEVID 解码与传感器型号表）；
//! - Libraries/Array_Math.js（array_all_equal / param_array_configured 语义）；
//! - HardwareReport/board_types.txt（板卡 ID → 名称）与 HardwareReport/*/params.json
//!   （机型/车架/舵机功能值名称）；
//! - modules/JsDataflashParser/parser.js（extractStartTime 的 GPS 起始时间换算、processFiles 的文件拼接）。
//!
//! RGCS 为 GPL-3.0-or-later；本文件是 Rust 重写，不复制上游页面/JS/资源。修改说明：
//! 1. 数据源改为 logparse::LogFile（DataFlash 解析结果）或 .param 文本；纯计算、无网络、无 DOM。
//! 2. 输出为 serde_json::Value；不返回 NaN/Infinity（非有限数值转 null 并在 warnings 说明）。
//! 3. 版本核对（GitHub API check_release）不执行：本工具离线，firmware.version_check = "offline"；
//!    上游那段在线追加文本（如 "Official release: ..." / "Warning: not official firmware release."）不进入结果。
//! 4. 有意修正：.param 文本解析跳过空行、# / ; 注释行和非法数值行（上游会把 # 当参数名写入、把
//!    无法解析的值变成 NaN）；上游 board_types.txt 没有的板卡（如 56）board_name 为 null。
//! 5. 有意修正：内嵌文件按 FILE 记录的 Length 截取原始 64 字节块再按记录顺序拼接（上游 processFiles
//!    先对每个 64 字节块做 C 字符串裁剪，导致二进制文件里的 NUL 字节丢失；同一日志 @SYS/storage.bin
//!    上游只得到 5974 B，按记录 Offset/Length 应为 32768 B）。文本文件两者一致。
//! 6. 未移植：Plotly 图表（CPU/内存/SW 栈/温度/电压/电源标志/数据率/日志统计饼图/时钟漂移/看门狗/内部错误
//!    详细文案）、GitHub 版本核对、网页交互与 Open In。log_stats 只给出记录/字节/时长摘要。
//! 7. GPS 起始时间按上游 extractStartTime 的 GPS 周+毫秒、减去日志起始偏移并扣除 GPS-UTC 闰秒计算；
//!    没有有效 3D 定位时 start_time_utc 为 null。
//!
//! ## 输入参数（params，均可省略；未知键忽略；类型错误/越界回 ToolError::BadParams）
//!
//! - minimal_base: "auto"（默认；日志带 PARM.Default 时等同 changed，否则 all）| "changed" | "all"。
//! - minimal_groups: 字符串数组，默认 []。对应上游 HTML 里 Minimal Configuration 的复选框，未选中的类别
//!   会被排除；["all"] 表示全部勾选（等价上游“全部可用项打勾”）。可用值见 MINIMAL_GROUPS：
//!   ins_gyro, ins_accel, ins_use, ins_position, compass_calibration, compass_ordering, compass_id,
//!   compass_use, declination, baro_calibration, baro_id, baro_wind_comp, airspeed_type,
//!   airspeed_calibration, airspeed_use, ahrs_trim, ahrs_orientation, rc_calibration, rc_reverse, rc_dz,
//!   rc_options, rc_flightmodes, stream_0..stream_6, osd_general, osd_screen_1..4,
//!   osd_param_screen_1..2。
//! - include_files: bool，默认 true。false 时 files = null、不提取内嵌文件内容。
//! - include_file_content: bool，默认 true；max_file_bytes: 0..=16777216，默认 65536。超过上限的文件
//!   只给 size 并置 content_omitted = true。
//! - include_param_values: bool，默认 true；false 时三组参数集只给 count + text，values = null。
//!
//! ## 结果 JSON（schema = 1, tool = "hardware_report"）
//!
//! - input: {kind: "bin"|"param", param_text_chars?}。
//! - hardware:
//!   - flight_controller（MSG 横幅里的飞控字符串，含板名+唯一硬件 ID，如 Pixhawk6X 004A0037 ...）,
//!     board_id, board_name（board_types.txt 查表，可能为 null）, build_type（ArduPilot BU:
//!     1 Rover / 2 Copter / 3 Plane / 4 AntennaTracker / 7 Sub / 12 Blimp / 13 Helicopter）,
//!     vehicle（显示名，如 "QuadPlane, tilt-rotor"）, vehicle_key, param_count, frame（[{name, value, label}]）。
//!   - inertial_sensors[]: {index(1..5), gyro_id, acc_id, gyro_device, acc_device, pos:[x,y,z](m),
//!     use(数值，非0启用), acc_cal, gyro_cal, acc_temp_cal, gyro_temp_cal, position_offset_set,
//!     acc_all_healthy?, gyro_all_healthy?}。*_device = {type,name,bus_type,bus_type_index,bus,address,
//!     devtype|sensor_id}（DEVID 解码，见 DecodeDevID）。
//!   - compasses[]: {index(1..7), id, full_inst, device, use, external, offsets_set, matrix_set,
//!     motor_set, all_healthy?}（offsets_set=已校准，matrix_set=铁校准，motor_set=电机补偿）。
//!   - barometers[]: {index, id, device, wind_cmp, all_healthy?}。
//!   - gps[]: {index, type, type_name, device(MSG "GPS n: ... as X" 解析，可 null), node_id,
//!     pos:[x,y,z](m), moving_base:[x,y,z]|null}。
//!   - airspeed_sensors[]: {index, id, device, use, all_healthy?}。
//!   - rangefinders[] / flow[] / viso[]: {index, type, pos:[x,y,z]}。
//!   - can_devices[]: {driver(数值或 "all"), node_id, name, version:"Maj.Min", uid1, uid2,
//!     uid1_hex, uid2_hex, hash(8位十六进制)}（UID 用 u64 精确值；上游 JS 以 f64 存 U64 会丢精度）。
//!   - outputs: {servo_count, rows:[{output, function(显示串，可能为空), function_value, can}]} 或 null。
//!   - iomcu: {status_read_errors, fc_errors, iomcu_errors, delayed_packets} 或 null。
//!   - watchdog(bool), crash_dump(bool), arming_checks_disabled(bool)。
//! - firmware: {fw_string, fw_hash, os_string, flight_controller, board_id, board_name, build_type,
//!   filter_version, maj, min, pat, version_check:"offline"}；.param 输入时这些除 version_check 外为 null。
//! - parameter_sets:
//!   - all: {count, values:{NAME:number}|null, text}；text 每行 "NAME,value\n"，按上游
//!     localeCompare(numeric) 自然排序（_ < 数字 < 字母，数字段按数值比较），值按 f32 最短往返格式
//!     （等价上游 param_to_string 的 Math.fround + 7/8/9 位有效数字循环）。
//!   - changed: {count, available, values|null, text, note?}；available=日志带 Default（.param 输入为 false，
//!     此时按上游函数行为 text 等同 all）。
//!   - minimal: {count, base:"changed"|"all", groups, values|null, text}；排除统计量/只读量与未选类别。
//! - param_changes: [{name, changes:[{time_s, value}]}]：日志记录期间发生变化的参数（排除 STAT_*，
//!   首项为变化前原值+原时间，随后每次新值；按首次变化顺序）。
//! - sensor_offsets: {origin:{name:"CG",x:0,y:0,z:0}, sensors:[{name, kind, index, x,y,z}], max_offset,
//!   has_plot}；坐标系 X 前 / Y 右 / Z 下，单位米（上游 POS_OFFSETS 3D 散点）。sensors 顺序：IMU 1..5、
//!   GPS 1 Master/Slave、GPS 2 ...、Rangefinder、FLOW 1、VISO 1。has_plot = max_offset > 0。
//! - waypoints: {missions:[{name, command_total, item_count, items:[{sequence,command,param1..4,
//!   latitude,longitude,altitude,frame}], text}], fences:[...], rally:[...]} 或 null（.param 或无相关消息）。
//!   text 为 QGC WPL 110 文本（上游 Download Waypoints 的内容）；fence 为 polygon fence（命令 5000–5004），
//!   rally 命令 5100（按 RALY.Flags 解高度基准）。
//! - files: [{name, size, encoding:"utf8"|"base64"|"omitted", text?, base64?, content_omitted}] 或 null。
//! - log_stats: {duration_s, start_time_utc(日志 GPS 起始时间，ISO UTC 或 null), start_time_unix_ms, records,
//!   data_records, formats, messages:[{name,count,bytes}]} 或 null。
//! - warnings: [string]。
//!
//! 函数入口：run(log, params, ctl)（DataFlash .bin）与 run_param_text(text, params, ctl)（.param 文本）。

#![allow(
    clippy::manual_div_ceil,
    clippy::unnecessary_map_or,
    clippy::redundant_guards,
    clippy::needless_range_loop,
    clippy::manual_range_contains,
    clippy::collapsible_if
)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use logparse::{FieldKind, LogFile};
use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

const SCHEMA: u64 = 1;
const DEFAULT_MAX_FILE_BYTES: u64 = 65_536;
const MAX_FILE_BYTES_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) const MINIMAL_GROUPS: &[&str] = &[
    "ins_gyro",
    "ins_accel",
    "ins_use",
    "ins_position",
    "compass_calibration",
    "compass_ordering",
    "compass_id",
    "compass_use",
    "declination",
    "baro_calibration",
    "baro_id",
    "baro_wind_comp",
    "airspeed_type",
    "airspeed_calibration",
    "airspeed_use",
    "ahrs_trim",
    "ahrs_orientation",
    "rc_calibration",
    "rc_reverse",
    "rc_dz",
    "rc_options",
    "rc_flightmodes",
    "stream_0",
    "stream_1",
    "stream_2",
    "stream_3",
    "stream_4",
    "stream_5",
    "stream_6",
    "osd_general",
    "osd_screen_1",
    "osd_screen_2",
    "osd_screen_3",
    "osd_screen_4",
    "osd_param_screen_1",
    "osd_param_screen_2",
];

pub(crate) const BOARD_TYPES_TSV: &str = r#"
3 RADIOLINK_MINI_PIX
5 PX4_FMU_V1
6 PX4_FLOW_V1
9 CUBE_F4
10 PX4_PIO_V2
11 PX4_FMU_V4
12 CRAZYFLIE
13 PX4_PIO_V3
14 CRAZYFLIE21
20 F4BY
28 FMUK66_V3
29 AV_X_V1
30 FMUK66_E
31 FMURT1062-V1
32 SMARTAP_PRO
33 AUAV_X2V1
42 OMNIBUSF4SD
50 PX4_FMU_V5
51 PX4_FMU_V5X
52 PX4_FMU_V6
53 PX4_FMU_V6X
55 SMARTAP_AIRLINK
57 ARK_FMU_V6X
64 TAP_V1
65 AEROFC_V1
66 TARGET_TAP_V2
78 HOLYBRO_PIX32_V5
79 HOLYBRO_CAN_GPS
80 ARK_CAN_FLOW
81 ARK_CAN_GPS
82 ARK_CAN_RTK_GPS
83 ARK_CANNODE
85 FF_RTK_CAN_GPS
86 PDW_MAS_MAIN-V1
88 MINDPX_V2
97 ATL_MANTIS_EDU
98 PX4_AEROCORE_V1
99 PX4_DISCOVERY_V1
120 CUBEYELLOW
121 OMNIBUSF7V2
122 KAKUTEF4
123 KAKUTEF7
124 REVOLUTION
125 MATEKF405
126 NUCLEOF767ZI
127 MATEKF405_WING
128 AIRBOTF4
130 SPARKYV2
131 OMNIBUSF4PRO
132 ANYFCF7
133 OMNIBUSNANOV6
134 SPEEDYBEEF4
135 F35LIGHTNING
136 MRO_X2V1_777
137 OMNIBUSF4V6
138 HELIOSPRING
139 DURANDAL
140 CUBEORANGE
141 MRO_CONTROL_ZERO
142 MRO_CONTROL_ZERO_OEM
143 MATEKF765_WING
144 JDMINIF405
145 KAKUTEF7_MINI
146 H757I_EVAL
212 THE_PEACH_K1
213 THE_PEACH_R1
1000 F103_PERIPH
1001 CUAV_GPS
1002 OMNIBUSF4
1004 F303_PERIPH
1005 ZUBAXGNSS
1006 NIGHTCRAWLER
1007 SKYBOT
1008 FRSKY_R9
1009 CUAV_NORA
1010 CUAV_X7_PRO
1011 SUCCEXF4
1012 LIGHTSPARKMINI
1013 MATEKH743
1014 MATEKF405_GPS
1015 MRO_NEXUS
1016 HITEC_MOSAIC
1017 MRO_PIXRACER_PRO
1018 TWD_H7
1019 MAMBA405
1020 H31_PIXC4
1021 QioTekZealotF427
1022 MRO_CTRL_ZERO_CLASSIC
1023 MRO_CTRL_ZERO_H7
1024 MRO_CTRL_ZERO_OEM_H7
1025 BEASTH7
1026 BEASTF7
1027 FlywooF745
1028 FreeflyRTK
1029 luminousbee5
1030 KAKUTEF4_MINI
1031 H31_PIXC4_PI
1032 H31_PIXC4_JETSON
1033 CUBEORANGE_JOEY
1034 SierraF9P
1035 HolybroGPS
1036 QioTekZealotH743
1037 HEREPRO
1038 MAMBABASICF4
1039 ARGOSDYNE_DP1000
1040 Nucleo491
1041 mRoM10095
1042 FlywooF745Nano
1043 HERE3PLUS
1044 BirdCANdy
1045 SKYSTARSF405DJI
1046 HITEC_AIRSPEED
1047 NucleoL496
1048 KakuteH7
1049 ICSI_Kestrel
1050 SierraL431
1051 NucleoL476
1052 SierraF405
1053 CarbonixL496
1054 MatekF405_TE
1055 SierraF412
1056 BEASTH7v2
1057 BEASTF7v2
1058 KakuteH7Mini
1059 JHEMCUGSF405A
1060 SPRACINGH7
1061 DEVEBOXH7
1062 MatekL431
1063 CUBEORANGEPLUS
1064 CarbonixF405
1065 QioTekAdeptF407
1066 QioTekAdeptF427
1067 FlyingMoonF407
1068 FlyingMoonF427
1069 CUBERED_PRIMARY
1070 CUBERED_SECONDARY
1071 GreenSight_UltraBlue
1072 GreenSight_microBlue
1073 MAMBAH743_V4
1074 REAPERF745_V2
1075 SKYSTARSH7HD
1076 PixSurveyA1
1077 AEROFOX_AIRSPEED
1078 ATOMRCF405
1079 CUBEPILOT_CANMOD
1080 AEROFOX_PMU
1081 JHEMCUGF16F405
1082 SPEEDYBEEF4V3
1083 PixPilot-V6
1084 JFB100
1085 C_RTK2_HP
1086 JUMPER_XIAKE800
1087 Sierra_F1
1088 HolybroCompass
1089 FOXEERH743_V1
1090 PixFlamingoL4R5_V1
1092 Sierra-TrueNav
1093 Sierra-TrueNorth
1094 Sierra-TrueSpeed
1095 Sierra-PrecisionPoint
1096 PixPilot-V3
1097 PixSurveyA2
1098 mRoCANPWM
1099 FlywooF405S_AIO
1100 mRoCANPower
1101 mRoControlOne
1102 rFCU
1103 rGNSS
1104 AEROFOX_AIRSPEED_DLVR
1105 KakuteH7-Wing
1106 SpeedyBeeF405WING
1107 PixSurveyA-IND
1108 SPRACINGH7RF
1109 AEROFOX_GNSS_F9P
1110 JFB110
1111 SDMODELH7V1
1112 FlyingMoonH743
1113 YJUAV_A6
1114 YJUAV_A6Nano
1115 ACNS_CM4PILOT
1116 ACNS_F405AIO
1117 BLITZF7
1118 RADIX2HD
1119 HEEWING_F405
1120 PodmanH7
1121 mRo-M10053
1122 mRo-M10044
1123 SIYI_N7
1124 mRoCZOEM_revG
1125 BETAFPV_F405
1126 QioTekAdeptH743
1127 YJUAV_A6SE
1128 QioTekAdept_6C
1129 PixFlamingoL4R5_V2
1130 PixFlamingoF427_V1
1131 PixFlamingoF767_V1
1132 PixFlamingoH743I
1133 PixFlamingoH743V
1134 AR-F407SmartBat
1135 SPEEDYBEEF4MINI
1136 TMOTORH7
1137 FlywooF405Pro
1151 VRBRAIN_V51
1152 VRBRAIN_V52
1154 VRBRAIN_V54
1205 ESP32_PERIPH
1206 ESP32S3_PERIPH
1351 VRUBRAIN_V51
1400 CUBEORANGE_PERIPH
1401 CUBEBLACK_PERIPH
1402 PIXRACER_PERIPH
1403 SWBOOMBOARD_PERIPH
1910 VRCORE_V10
10053 Pixhawk6_ODID
10140 CubeOrange_ODID
41775 MODALAI_FC_V1
41776 MODALAI_FC_V2
41777 MODALAI_VOXL2_IO
"#;

pub(crate) const VEHICLE_VALUE_NAMES_JSON: &str = r#"{"Rover":{"FRAME_CLASS":{"0":"Undefined","1":"Rover","2":"Boat","3":"BalanceBot"},"FRAME_TYPE":{"0":"Default","1":"Omni3","2":"OmniX","3":"OmniPlus","4":"Omni3Mecanum"},"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","10":"CameraTrigger","12":"Mount2Yaw","13":"Mount2Pitch","14":"Mount2Roll","15":"Mount2Retract","22":"SprayerPump","23":"SprayerSpinner","26":"GroundSteering","28":"Gripper","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","51":"RCIN1","52":"RCIN2","53":"RCIN3","54":"RCIN4","55":"RCIN5","56":"RCIN6","57":"RCIN7","58":"RCIN8","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","70":"Throttle","73":"ThrottleLeft","74":"ThrottleRight","88":"Winch","89":"Main Sail","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","128":"WingSailElevator","129":"ProfiLED1","130":"ProfiLED2","131":"ProfiLED3","132":"ProfiLEDClock","133":"Winch Clutch","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","137":"SailMastRotation","138":"Alarm","139":"Alarm Inverted","140":"RCIN1Scaled","141":"RCIN2Scaled","142":"RCIN3Scaled","143":"RCIN4Scaled","144":"RCIN5Scaled","145":"RCIN6Scaled","146":"RCIN7Scaled","147":"RCIN8Scaled","148":"RCIN9Scaled","149":"RCIN10Scaled","150":"RCIN11Scaled","151":"RCIN12Scaled","152":"RCIN13Scaled","153":"RCIN14Scaled","154":"RCIN15Scaled","155":"RCIN16Scaled","-1":"GPIO"}},"Copter":{"FRAME_CLASS":{"0":"Undefined","1":"Quad","2":"Hexa","3":"Octa","4":"OctaQuad","5":"Y6","6":"Heli","7":"Tri","8":"SingleCopter","9":"CoaxCopter","10":"BiCopter","11":"Heli_Dual","12":"DodecaHexa","13":"HeliQuad","14":"Deca","15":"Scripting Matrix","16":"6DoF Scripting","17":"Dynamic Scripting Matrix"},"FRAME_TYPE":{"0":"Plus","1":"X","2":"V","3":"H","4":"V-Tail","5":"A-Tail","10":"Y6B","11":"Y6F","12":"BetaFlightX","13":"DJIX","14":"ClockwiseX","15":"I","18":"BetaFlightXReversed","19":"Y4"},"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","10":"CameraTrigger","12":"Mount2Yaw","13":"Mount2Pitch","14":"Mount2Roll","15":"Mount2Retract","22":"SprayerPump","23":"SprayerSpinner","27":"Parachute","28":"Gripper","29":"LandingGear","30":"EngineRunEnable","31":"HeliRSC","32":"HeliTailRSC","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","37":"Motor5","38":"Motor6","39":"Motor7","40":"Motor8","51":"RCIN1","52":"RCIN2","53":"RCIN3","54":"RCIN4","55":"RCIN5","56":"RCIN6","57":"RCIN7","58":"RCIN8","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","73":"ThrottleLeft","74":"ThrottleRight","75":"TiltMotorFrontLeft","76":"TiltMotorFrontRight","81":"BoostThrottle","82":"Motor9","83":"Motor10","84":"Motor11","85":"Motor12","88":"Winch","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","124":"RateRoll","125":"RatePitch","126":"RateThrust","127":"RateYaw","129":"ProfiLED1","130":"ProfiLED2","131":"ProfiLED3","132":"ProfiLEDClock","133":"Winch Clutch","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","138":"Alarm","139":"Alarm Inverted","140":"RCIN1Scaled","141":"RCIN2Scaled","142":"RCIN3Scaled","143":"RCIN4Scaled","144":"RCIN5Scaled","145":"RCIN6Scaled","146":"RCIN7Scaled","147":"RCIN8Scaled","148":"RCIN9Scaled","149":"RCIN10Scaled","150":"RCIN11Scaled","151":"RCIN12Scaled","152":"RCIN13Scaled","153":"RCIN14Scaled","154":"RCIN15Scaled","155":"RCIN16Scaled","160":"Motor13","161":"Motor14","162":"Motor15","163":"Motor16","164":"Motor17","165":"Motor18","166":"Motor19","167":"Motor20","168":"Motor21","169":"Motor22","170":"Motor23","171":"Motor24","172":"Motor25","173":"Motor26","174":"Motor27","175":"Motor28","176":"Motor29","177":"Motor30","178":"Motor31","179":"Motor32","-1":"GPIO"}},"Plane":{"Q_FRAME_CLASS":{"0":"Undefined","1":"Quad","2":"Hexa","3":"Octa","4":"OctaQuad","5":"Y6","7":"Tri","10":"Single/Dual","12":"DodecaHexa","14":"Deca","15":"Scripting Matrix","17":"Dynamic Scripting Matrix"},"Q_FRAME_TYPE":{"0":"Plus","1":"X","2":"V","3":"H","4":"V-Tail","5":"A-Tail","10":"Y6B","11":"Y6F","12":"BetaFlightX","13":"DJIX","14":"ClockwiseX","15":"I","16":"MOTOR_FRAME_TYPE_NYT_PLUS","17":"MOTOR_FRAME_TYPE_NYT_X","18":"BetaFlightXReversed","19":"Y4"},"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","2":"Flap","3":"FlapAuto","4":"Aileron","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","10":"CameraTrigger","12":"Mount2Yaw","13":"Mount2Pitch","14":"Mount2Roll","15":"Mount2Retract","16":"DifferentialSpoilerLeft1","17":"DifferentialSpoilerRight1","19":"Elevator","21":"Rudder","22":"SprayerPump","23":"SprayerSpinner","24":"FlaperonLeft","25":"FlaperonRight","26":"GroundSteering","27":"Parachute","28":"Gripper","29":"LandingGear","30":"EngineRunEnable","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","37":"Motor5","38":"Motor6","39":"Motor7/TailTiltServo","40":"Motor8","41":"TiltMotorsFront","45":"TiltMotorsRear","46":"TiltMotorRearLeft","47":"TiltMotorRearRight","51":"RCIN1","52":"RCIN2","53":"RCIN3","54":"RCIN4","55":"RCIN5","56":"RCIN6","57":"RCIN7","58":"RCIN8","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","67":"Ignition","69":"Starter","70":"Throttle","73":"ThrottleLeft","74":"ThrottleRight","75":"TiltMotorFrontLeft","76":"TiltMotorFrontRight","77":"ElevonLeft","78":"ElevonRight","79":"VTailLeft","80":"VTailRight","82":"Motor9","83":"Motor10","84":"Motor11","85":"Motor12","86":"DifferentialSpoilerLeft2","87":"DifferentialSpoilerRight2","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","110":"Airbrakes","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","124":"RateRoll","125":"RatePitch","126":"RateThrust","127":"RateYaw","129":"ProfiLED1","130":"ProfiLED2","131":"ProfiLED3","132":"ProfiLEDClock","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","138":"Alarm","139":"Alarm Inverted","140":"RCIN1Scaled","141":"RCIN2Scaled","142":"RCIN3Scaled","143":"RCIN4Scaled","144":"RCIN5Scaled","145":"RCIN6Scaled","146":"RCIN7Scaled","147":"RCIN8Scaled","148":"RCIN9Scaled","149":"RCIN10Scaled","150":"RCIN11Scaled","151":"RCIN12Scaled","152":"RCIN13Scaled","153":"RCIN14Scaled","154":"RCIN15Scaled","155":"RCIN16Scaled","160":"Motor13","161":"Motor14","162":"Motor15","163":"Motor16","164":"Motor17","165":"Motor18","166":"Motor19","167":"Motor20","168":"Motor21","169":"Motor22","170":"Motor23","171":"Motor24","172":"Motor25","173":"Motor26","174":"Motor27","175":"Motor28","176":"Motor29","177":"Motor30","178":"Motor31","179":"Motor32","-1":"GPIO"}},"AntennaTracker":{"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","2":"Flap","3":"FlapAuto","4":"Aileron","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","10":"CameraTrigger","12":"Mount2Yaw","13":"Mount2Pitch","14":"Mount2Roll","15":"Mount2Retract","16":"DifferentialSpoilerLeft1","17":"DifferentialSpoilerRight1","19":"Elevator","21":"Rudder","22":"SprayerPump","23":"SprayerSpinner","24":"FlaperonLeft","25":"FlaperonRight","26":"GroundSteering","27":"Parachute","28":"Gripper","29":"LandingGear","30":"EngineRunEnable","31":"HeliRSC","32":"HeliTailRSC","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","37":"Motor5","38":"Motor6","39":"Motor7","40":"Motor8","41":"TiltMotorsFront","45":"TiltMotorsRear","46":"TiltMotorRearLeft","47":"TiltMotorRearRight","51":"RCIN1","52":"RCIN2","53":"RCIN3","54":"RCIN4","55":"RCIN5","56":"RCIN6","57":"RCIN7","58":"RCIN8","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","67":"Ignition","69":"Starter","70":"Throttle","71":"TrackerYaw","72":"TrackerPitch","73":"ThrottleLeft","74":"ThrottleRight","75":"TiltMotorFrontLeft","76":"TiltMotorFrontRight","77":"ElevonLeft","78":"ElevonRight","79":"VTailLeft","80":"VTailRight","81":"BoostThrottle","82":"Motor9","83":"Motor10","84":"Motor11","85":"Motor12","86":"DifferentialSpoilerLeft2","87":"DifferentialSpoilerRight2","88":"Winch","89":"Main Sail","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","124":"RateRoll","125":"RatePitch","126":"RateThrust","127":"RateYaw","128":"WingSailElevator","129":"ProfiLED1","130":"ProfiLED2","131":"ProfiLED3","132":"ProfiLEDClock","133":"Winch Clutch","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","137":"SailMastRotation","138":"Alarm","139":"Alarm Inverted","140":"RCIN1Scaled","141":"RCIN2Scaled","142":"RCIN3Scaled","143":"RCIN4Scaled","144":"RCIN5Scaled","145":"RCIN6Scaled","146":"RCIN7Scaled","147":"RCIN8Scaled","148":"RCIN9Scaled","149":"RCIN10Scaled","150":"RCIN11Scaled","151":"RCIN12Scaled","152":"RCIN13Scaled","153":"RCIN14Scaled","154":"RCIN15Scaled","155":"RCIN16Scaled","180":"CameraZoom","-1":"GPIO"}},"Sub":{"FRAME_CONFIG":{"0":"BlueROV1","1":"Vectored","2":"Vectored_6DOF","3":"Vectored_6DOF_90","4":"SimpleROV-3","5":"SimpleROV-4","6":"SimpleROV-5","7":"Custom"},"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","28":"Gripper","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","37":"Motor5","38":"Motor6","39":"Motor7","40":"Motor8","51":"RCIN1/Pitch","52":"RCIN2/Roll","53":"RCIN3/HeaveVertical","54":"RCIN4/YawTurn","55":"RCIN5/SurgeForward","56":"RCIN6/SwayLateral","57":"RCIN7/CameraPan","58":"RCIN8/CameraTilt","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","82":"Motor9","83":"Motor10","84":"Motor11","85":"Motor12","88":"Winch","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","181":"Lights1","182":"Lights2","183":"VideoSwitch","184":"Actuator1","185":"Actuator2","186":"Actuator3","187":"Actuator4","188":"Actuator5","189":"Actuator6","-1":"GPIO"}},"Blimp":{"SERVO1_FUNCTION":{"0":"Disabled","1":"RCPassThru","2":"Flap","3":"FlapAuto","4":"Aileron","6":"Mount1Yaw","7":"Mount1Pitch","8":"Mount1Roll","9":"Mount1Retract","10":"CameraTrigger","12":"Mount2Yaw","13":"Mount2Pitch","14":"Mount2Roll","15":"Mount2Retract","16":"DifferentialSpoilerLeft1","17":"DifferentialSpoilerRight1","19":"Elevator","21":"Rudder","22":"SprayerPump","23":"SprayerSpinner","24":"FlaperonLeft","25":"FlaperonRight","26":"GroundSteering","27":"Parachute","28":"Gripper","29":"LandingGear","30":"EngineRunEnable","31":"HeliRSC","32":"HeliTailRSC","33":"Motor1","34":"Motor2","35":"Motor3","36":"Motor4","37":"Motor5","38":"Motor6","39":"Motor7","40":"Motor8","41":"TiltMotorsFront","45":"TiltMotorsRear","46":"TiltMotorRearLeft","47":"TiltMotorRearRight","51":"RCIN1","52":"RCIN2","53":"RCIN3","54":"RCIN4","55":"RCIN5","56":"RCIN6","57":"RCIN7","58":"RCIN8","59":"RCIN9","60":"RCIN10","61":"RCIN11","62":"RCIN12","63":"RCIN13","64":"RCIN14","65":"RCIN15","66":"RCIN16","67":"Ignition","69":"Starter","70":"Throttle","71":"TrackerYaw","72":"TrackerPitch","73":"ThrottleLeft","74":"ThrottleRight","75":"TiltMotorFrontLeft","76":"TiltMotorFrontRight","77":"ElevonLeft","78":"ElevonRight","79":"VTailLeft","80":"VTailRight","81":"BoostThrottle","82":"Motor9","83":"Motor10","84":"Motor11","85":"Motor12","86":"DifferentialSpoilerLeft2","87":"DifferentialSpoilerRight2","88":"Winch","89":"Main Sail","90":"CameraISO","91":"CameraAperture","92":"CameraFocus","93":"CameraShutterSpeed","94":"Script1","95":"Script2","96":"Script3","97":"Script4","98":"Script5","99":"Script6","100":"Script7","101":"Script8","102":"Script9","103":"Script10","104":"Script11","105":"Script12","106":"Script13","107":"Script14","108":"Script15","109":"Script16","120":"NeoPixel1","121":"NeoPixel2","122":"NeoPixel3","123":"NeoPixel4","124":"RateRoll","125":"RatePitch","126":"RateThrust","127":"RateYaw","128":"WingSailElevator","129":"ProfiLED1","130":"ProfiLED2","131":"ProfiLED3","132":"ProfiLEDClock","133":"Winch Clutch","134":"SERVOn_MIN","135":"SERVOn_TRIM","136":"SERVOn_MAX","137":"SailMastRotation","138":"Alarm","139":"Alarm Inverted","140":"RCIN1Scaled","141":"RCIN2Scaled","142":"RCIN3Scaled","143":"RCIN4Scaled","144":"RCIN5Scaled","145":"RCIN6Scaled","146":"RCIN7Scaled","147":"RCIN8Scaled","148":"RCIN9Scaled","149":"RCIN10Scaled","150":"RCIN11Scaled","151":"RCIN12Scaled","152":"RCIN13Scaled","153":"RCIN14Scaled","154":"RCIN15Scaled","155":"RCIN16Scaled","180":"CameraZoom","-1":"GPIO"}}}"#;

// ---------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------

pub(crate) fn finite_or_null(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

fn ensure_object(params: &Value) -> Result<(), ToolError> {
    if params.is_object() || params.is_null() {
        Ok(())
    } else {
        Err(bad(i18n::tr!("be.lt_review.err.params_must_be_object")))
    }
}

fn bool_opt(p: &Map<String, Value>, key: &str, default: bool) -> Result<bool, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(bad(i18n::tr!(
            "be.lt_review.err.must_be_bool",
            "key" => key
        ))),
    }
}

fn u64_opt(p: &Map<String, Value>, key: &str, default: u64) -> Result<u64, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|x| x.is_finite() && *x >= 0.0 && x.fract() == 0.0)
                    .map(|x| x as u64)
            })
            .ok_or_else(|| {
                bad(i18n::tr!(
                    "be.lt_review.err.must_be_non_negative_integer",
                    "key" => key
                ))
            }),
        Some(_) => Err(bad(i18n::tr!(
            "be.lt_review.err.must_be_non_negative_integer",
            "key" => key
        ))),
    }
}

/// JS 数值作为对象键时的字符串形式（0 → "0"）。
pub(crate) fn js_num_key(v: f64) -> String {
    if !v.is_finite() {
        return "NaN".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn weight(c: u8) -> u32 {
    if c == b'_' {
        0
    } else if c.is_ascii_digit() {
        1
    } else if c.is_ascii_uppercase() {
        2 + u32::from(c - b'A')
    } else if c.is_ascii_lowercase() {
        2 + u32::from(c.to_ascii_uppercase() - b'A')
    } else {
        100 + u32::from(c)
    }
}

/// 模拟 JS String.prototype.localeCompare(b, undefined, {numeric:true}) 对 ArduPilot 参数名的排序：
/// _ < 数字段（按数值，数字段整体 < 字母）< 字母（忽略大小写）。对样本的三组导出与 changed/minimal
/// 共 13 个集合逐项核对为 0 差异（见 .tmp 草稿 test_sort2.mjs）。
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        let da = ab[i].is_ascii_digit();
        let db = bb[j].is_ascii_digit();
        if da && db {
            let si = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let ta = a[si..i].trim_start_matches('0');
            let tb = b[sj..j].trim_start_matches('0');
            if ta.len() != tb.len() {
                return ta.len().cmp(&tb.len());
            }
            match ta.cmp(tb) {
                Ordering::Equal => {}
                o => return o,
            }
            continue;
        }
        if da != db {
            let wa = if da { 1 } else { weight(ab[i]) };
            let wb = if db { 1 } else { weight(bb[j]) };
            if wa != wb {
                return wa.cmp(&wb);
            }
            return if da {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let wa = weight(ab[i]);
        let wb = weight(bb[j]);
        if wa != wb {
            return wa.cmp(&wb);
        }
        if ab[i] != bb[j] {
            let la = ab[i].to_ascii_lowercase();
            let lb = bb[j].to_ascii_lowercase();
            if la == lb {
                return ab[i].cmp(&bb[j]);
            }
            return la.cmp(&lb);
        }
        i += 1;
        j += 1;
    }
    ab.len().cmp(&bb.len())
}

/// 上游 param_to_string：先转 f32，再取最短可往返十进制（Rust f32 Display 即最短往返）。
fn param_to_string(v: f64) -> String {
    let f = v as f32;
    if f == 0.0 {
        "0".to_string()
    } else if f.is_finite() {
        format!("{f}")
    } else {
        "0".to_string()
    }
}

/// NAME,value\n 文本；按自然排序（等价上游 get_param_download_text）。
pub(crate) fn param_text(values: &BTreeMap<String, f64>) -> String {
    let mut keys: Vec<&String> = values.keys().collect();
    keys.sort_by(|a, b| natural_cmp(a, b).then_with(|| a.cmp(b)));
    let mut out = String::with_capacity(keys.len() * 24);
    for k in keys {
        out.push_str(k);
        out.push(',');
        out.push_str(&param_to_string(values[k]));
        out.push('\n');
    }
    out
}

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

// ---------------------------------------------------------------------------
// 板卡 / 机型元数据
// ---------------------------------------------------------------------------

pub(crate) fn board_name_for(id: u32) -> Option<&'static str> {
    for line in BOARD_TYPES_TSV.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.splitn(2, ' ');
        let Some(id_s) = it.next() else { continue };
        let Some(name) = it.next() else { continue };
        if id_s.parse::<u32>().ok() == Some(id) {
            return Some(name.trim());
        }
    }
    None
}

fn build_type_name(id: u32) -> Option<&'static str> {
    match id {
        1 => Some("ArduRover"),
        2 => Some("ArduCopter"),
        3 => Some("ArduPlane"),
        4 => Some("AntennaTracker"),
        7 => Some("ArduSub"),
        12 => Some("Blimp"),
        _ => None,
    }
}

fn build_type_id(name: &str) -> Option<u32> {
    match name {
        "ArduRover" => Some(1),
        "ArduCopter" => Some(2),
        "ArduPlane" => Some(3),
        "AntennaTracker" => Some(4),
        "ArduSub" => Some(7),
        "Blimp" => Some(12),
        _ => None,
    }
}

fn vehicle_meta() -> Value {
    serde_json::from_str(VEHICLE_VALUE_NAMES_JSON).unwrap_or(Value::Null)
}

fn value_name(meta: &Value, vehicle_key: &str, param: &str, value: f64) -> Option<String> {
    let vals = meta.get(vehicle_key)?.get(param)?.as_object()?;
    vals.get(&js_num_key(value))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

// ---------------------------------------------------------------------------
// 固件 / 飞控 / 起始时间
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub(crate) struct VersionInfo {
    pub flight_controller: Option<String>,
    pub board_id: Option<u32>,
    pub fw_string: Option<String>,
    pub fw_hash: Option<String>,
    pub os_string: Option<String>,
    pub build_type: Option<u32>,
    pub filter_version: Option<f64>,
    pub maj: Option<f64>,
    pub min: Option<f64>,
    pub pat: Option<f64>,
}

fn msgs_of<'a>(log: &'a LogFile, name: &str) -> Vec<&'a logparse::Message> {
    match log.format_by_name(name) {
        Some(f) => {
            let tid = f.type_id;
            log.messages.iter().filter(|m| m.type_id == tid).collect()
        }
        None => Vec::new(),
    }
}

fn msg_str(log: &LogFile, m: &logparse::Message, name: &str) -> Option<String> {
    log.field(m, name).and_then(|v| v.as_str())
}

fn msg_num(log: &LogFile, m: &logparse::Message, name: &str) -> Option<f64> {
    log.field(m, name).and_then(|v| v.as_f64())
}

/// 从 MSG 横幅解析 ArduXxx ... (hash)；返回 (完整匹配, 固件族, hash)。
fn parse_msg_banner(msg: &str) -> Option<(String, &'static str, String)> {
    const TYPES: [&str; 6] = [
        "ArduRover",
        "ArduCopter",
        "ArduPlane",
        "AntennaTracker",
        "ArduSub",
        "Blimp",
    ];
    let mut best: Option<(usize, &'static str)> = None;
    for t in TYPES {
        if let Some(pos) = msg.find(t) {
            if best.map_or(true, |(p, _)| pos < p) {
                best = Some((pos, t));
            }
        }
    }
    let (start, typ) = best?;
    let after = start + typ.len();
    let rest = msg.get(after..)?;
    let rb = rest.as_bytes();
    // 模拟 /(ArduXxx).+\((.+)\)/：.+ 贪婪 → 取最后一个能形成 "(至少1字符)" 的左括号。
    let mut chosen: Option<(usize, usize)> = None;
    for i in (1..rb.len()).rev() {
        if rb[i] == b'(' {
            if let Some(rel) = rest[i + 1..].rfind(')') {
                if rel >= 1 {
                    chosen = Some((i, i + 1 + rel));
                    break;
                }
            }
        }
    }
    let (open, close) = chosen?;
    let full = msg.get(start..after + close + 1)?.to_string();
    let hash = rest.get(open + 1..close)?.to_string();
    Some((full, typ, hash))
}

pub(crate) fn get_version_and_board(log: &LogFile) -> VersionInfo {
    let mut v = VersionInfo::default();

    if let Some(ver) = msgs_of(log, "VER").first() {
        v.fw_string = msg_str(log, ver, "FWS").filter(|s| !s.is_empty());
        if let Some(gh) = msg_num(log, ver, "GH") {
            v.fw_hash = Some(format!("{:08x}", gh as u64));
        }
        if let Some(apj) = msg_num(log, ver, "APJ") {
            if apj != 0.0 {
                v.board_id = Some(apj as u32);
            }
        }
        if let Some(bu) = msg_num(log, ver, "BU") {
            v.build_type = Some(bu as u32);
        }
        if let Some(fv) = msg_num(log, ver, "FV") {
            v.filter_version = Some(fv);
        }
        v.maj = msg_num(log, ver, "Maj");
        v.min = msg_num(log, ver, "Min");
        v.pat = msg_num(log, ver, "Pat");

        if let (Some(bt), Some(fw)) = (v.build_type, v.fw_string.as_mut()) {
            if let Some(base) = build_type_name(bt) {
                if !fw.starts_with(base) {
                    let fmt_part =
                        |x: Option<f64>| x.map(js_num_key).unwrap_or_else(|| "?".to_string());
                    let ext = format!(
                        " [{} V{}.{}.{}]",
                        base,
                        fmt_part(v.maj),
                        fmt_part(v.min),
                        fmt_part(v.pat)
                    );
                    fw.push_str(&ext);
                }
            }
        }
    }

    let msgs: Vec<String> = msgs_of(log, "MSG")
        .iter()
        .filter_map(|m| msg_str(log, m, "Message"))
        .collect();
    if msgs.len() >= 4 {
        for i in 0..=msgs.len() - 4 {
            if let Some(fw) = v.fw_string.as_deref() {
                if fw != msgs[i] {
                    continue;
                }
            }
            if !msgs[i + 3].starts_with("Param space used:") {
                continue;
            }
            let Some((full, typ, hash)) = parse_msg_banner(&msgs[i]) else {
                continue;
            };
            if v.fw_string.is_none() {
                v.fw_string = Some(full);
            }
            if v.build_type.is_none() {
                v.build_type = build_type_id(typ);
            }
            if v.fw_hash.is_none() {
                v.fw_hash = Some(hash);
            }
            v.os_string = Some(msgs[i + 1].clone());
            v.flight_controller = Some(msgs[i + 2].clone());
            break;
        }
    }

    v
}

// ---------------------------------------------------------------------------
// 参数状态
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct ParamChange {
    pub time_s: f64,
    pub value: f64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ParamState {
    /// 最终值（同名取最后一条）。
    pub params: BTreeMap<String, f64>,
    /// PARM.Default；旧日志无 Default 字段时为空。
    pub defaults: BTreeMap<String, f64>,
    /// 按首次变化顺序：参数名 → 变化序列（首项为原值+原时间）。
    pub changes: Vec<(String, Vec<ParamChange>)>,
    change_index: HashMap<String, usize>,
    pub skipped_nonfinite: u64,
}

/// 从 DataFlash PARM 记录构造参数状态（含 Default 与日志内变化）。
pub(crate) fn load_param_state(log: &LogFile, ctl: &mut Ctl<'_>) -> Result<ParamState, ToolError> {
    let mut st = ParamState::default();
    let Some(fmt) = log.format_by_name("PARM") else {
        return Ok(st);
    };
    let tid = fmt.type_id;
    let mut param_time: HashMap<String, f64> = HashMap::new();
    let mut seen: u64 = 0;
    for m in &log.messages {
        if m.type_id != tid {
            continue;
        }
        seen += 1;
        if seen % 4096 == 0 {
            ctl.checkpoint()?;
        }
        let Some(name) = msg_str(log, m, "Name") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let Some(value) = msg_num(log, m, "Value") else {
            continue;
        };
        if !value.is_finite() {
            st.skipped_nonfinite += 1;
            continue;
        }
        let time_s = m.time_us as f64 / 1e6;
        if let Some(&old) = st.params.get(&name) {
            if old != value {
                let idx = match st.change_index.get(&name) {
                    Some(&i) => i,
                    None => {
                        let i = st.changes.len();
                        let old_t = param_time.get(&name).copied().unwrap_or(0.0);
                        st.changes.push((
                            name.clone(),
                            vec![ParamChange {
                                time_s: old_t,
                                value: old,
                            }],
                        ));
                        st.change_index.insert(name.clone(), i);
                        i
                    }
                };
                st.changes[idx].1.push(ParamChange { time_s, value });
            }
        }
        st.params.insert(name.clone(), value);
        param_time.insert(name.clone(), time_s);
        if let Some(def) = msg_num(log, m, "Default") {
            if def.is_finite() {
                st.defaults.insert(name, def);
            }
        }
    }
    Ok(st)
}

/// .param 文本解析。每行取前两个以空白/,/=/Tab 分隔的 token；跳过空行、# / ; 注释与非法数值。
pub(crate) fn parse_param_text(
    text: &str,
) -> Result<(BTreeMap<String, f64>, Vec<String>), ToolError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut params = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut skipped = 0u64;
    let mut first_bad: Option<u64> = None;
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with("//")
        {
            continue;
        }
        let mut toks = line
            .split(|c: char| c.is_whitespace() || c == ',' || c == '=')
            .filter(|s| !s.is_empty());
        let Some(name) = toks.next() else { continue };
        let Some(val_s) = toks.next() else {
            skipped += 1;
            first_bad.get_or_insert((ln + 1) as u64);
            continue;
        };
        match val_s.parse::<f64>() {
            Ok(v) if v.is_finite() => {
                params.insert(name.to_string(), v);
            }
            _ => {
                skipped += 1;
                first_bad.get_or_insert((ln + 1) as u64);
            }
        }
    }
    if skipped > 0 {
        warnings.push(i18n::tr!(
            "be.lt_review.hardware_report.warn_bad_param_lines",
            "skipped" => skipped,
            "line" => first_bad.unwrap_or(0)
        ));
    }
    if params.is_empty() {
        return Err(bad(i18n::tr!(
            "be.lt_review.hardware_report.err_no_param_lines"
        )));
    }
    Ok((params, warnings))
}

// ---------------------------------------------------------------------------
// 选项
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BaseMode {
    Auto,
    Changed,
    All,
}

#[derive(Debug, Clone)]
struct Options {
    minimal_base: BaseMode,
    minimal_groups: Vec<String>,
    include_files: bool,
    include_file_content: bool,
    max_file_bytes: u64,
    include_param_values: bool,
}

fn parse_options(params: &Value) -> Result<Options, ToolError> {
    ensure_object(params)?;
    let empty = Map::new();
    let p = params.as_object().unwrap_or(&empty);
    let minimal_base = match p.get("minimal_base") {
        None | Some(Value::Null) => BaseMode::Auto,
        Some(Value::String(s)) => match s.as_str() {
            "auto" => BaseMode::Auto,
            "changed" => BaseMode::Changed,
            "all" => BaseMode::All,
            other => {
                return Err(bad(i18n::tr!(
                    "be.lt_review.hardware_report.err_bad_minimal_base_value",
                    "value" => format!("{other:?}")
                )));
            }
        },
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_review.hardware_report.err_minimal_base_type"
            )));
        }
    };
    let mut minimal_groups: Vec<String> = Vec::new();
    match p.get("minimal_groups") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "all" => {
            minimal_groups = MINIMAL_GROUPS.iter().map(|s| (*s).to_string()).collect();
        }
        Some(Value::String(s)) if s == "none" => {}
        Some(Value::Array(a)) => {
            for item in a {
                let Some(s) = item.as_str() else {
                    return Err(bad(i18n::tr!(
                        "be.lt_review.hardware_report.err_minimal_groups_not_array"
                    )));
                };
                if s == "all" {
                    for g in MINIMAL_GROUPS {
                        if !minimal_groups.iter().any(|x| x == g) {
                            minimal_groups.push((*g).to_string());
                        }
                    }
                } else if MINIMAL_GROUPS.contains(&s) {
                    if !minimal_groups.iter().any(|x| x == s) {
                        minimal_groups.push(s.to_string());
                    }
                } else {
                    return Err(bad(i18n::tr!(
                        "be.lt_review.hardware_report.err_minimal_groups_unknown",
                        "value" => format!("{s:?}")
                    )));
                }
            }
        }
        Some(_) => {
            return Err(bad(i18n::tr!(
                "be.lt_review.hardware_report.err_minimal_groups_type"
            )));
        }
    }
    let include_files = bool_opt(p, "include_files", true)?;
    let include_file_content = bool_opt(p, "include_file_content", true)?;
    let include_param_values = bool_opt(p, "include_param_values", true)?;
    let max_file_bytes = u64_opt(p, "max_file_bytes", DEFAULT_MAX_FILE_BYTES)?;
    if max_file_bytes > MAX_FILE_BYTES_LIMIT {
        return Err(bad(i18n::tr!(
            "be.lt_review.hardware_report.err_max_file_bytes_limit",
            "limit" => MAX_FILE_BYTES_LIMIT
        )));
    }
    Ok(Options {
        minimal_base,
        minimal_groups,
        include_files,
        include_file_content,
        max_file_bytes,
        include_param_values,
    })
}

fn minimal_specs(group: &str) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let v3 = |p: &str| -> [String; 3] { [format!("{p}X"), format!("{p}Y"), format!("{p}Z")] };
    match group {
        "ins_gyro" | "ins_accel" | "ins_use" | "ins_position" => {
            for i in 0..5usize {
                let n = ins_names(i);
                let names: Vec<String> = match group {
                    "ins_gyro" => n
                        .gyro_offset
                        .iter()
                        .cloned()
                        .chain([n.gyro_id.clone(), n.gyro_cal_temp.clone()])
                        .collect(),
                    "ins_accel" => n
                        .acc_offset
                        .iter()
                        .cloned()
                        .chain(n.acc_scale.iter().cloned())
                        .chain([n.acc_id.clone(), n.acc_cal_temp.clone()])
                        .collect(),
                    "ins_use" => vec![n.use_name.clone()],
                    _ => n.pos.to_vec(),
                };
                out.extend(names);
            }
        }
        "compass_calibration" => {
            for i in 1..=3u32 {
                let c = compass_names(i);
                out.extend(c.offsets.iter().cloned());
                out.extend(c.diagonals.iter().cloned());
                out.extend(c.off_diagonals.iter().cloned());
                out.extend(c.motor.iter().cloned());
                out.push(c.scale.clone());
                out.push(c.orientation.clone());
            }
        }
        "compass_ordering" => {
            for i in 1..=3u32 {
                out.push(format!("COMPASS_PRIO{i}_ID"));
            }
        }
        "compass_id" => {
            for i in 1..=3u32 {
                let c = compass_names(i);
                out.push(c.id.clone());
                out.push(c.external.clone());
            }
            for i in 4..=8u32 {
                out.push(format!("COMPASS_DEV_ID{i}"));
            }
        }
        "compass_use" => {
            for i in 1..=3u32 {
                out.push(compass_names(i).use_name);
            }
        }
        "declination" => out.push("COMPASS_DEC".to_string()),
        "baro_calibration" | "baro_id" | "baro_wind_comp" => {
            for i in 0..3usize {
                let n = baro_names(i);
                match group {
                    "baro_calibration" => out.push(n.gnd_press),
                    "baro_id" => out.push(n.id),
                    _ => {
                        out.push(n.wind_enabled);
                        out.extend(n.wind_coeffs);
                    }
                }
            }
        }
        "airspeed_type" | "airspeed_calibration" | "airspeed_use" => {
            for i in 0..2usize {
                let n = airspeed_names(i);
                match group {
                    "airspeed_type" => out.extend(n.type_fields),
                    "airspeed_calibration" => out.extend([n.offset, n.ratio, n.auto_cal]),
                    _ => out.push(n.use_name),
                }
            }
        }
        "ahrs_trim" => out.extend(v3("AHRS_TRIM_")),
        "ahrs_orientation" => out.push("AHRS_ORIENTATION".to_string()),
        "rc_calibration" | "rc_reverse" | "rc_dz" | "rc_options" => {
            for i in 1..=16u32 {
                let p = format!("RC{i}_");
                match group {
                    "rc_calibration" => {
                        out.extend([format!("{p}MIN"), format!("{p}MAX"), format!("{p}TRIM")])
                    }
                    "rc_reverse" => out.push(format!("{p}REVERSED")),
                    "rc_dz" => out.push(format!("{p}DZ")),
                    _ => out.push(format!("{p}OPTION")),
                }
            }
        }
        "rc_flightmodes" => {
            out.push("FLTMODE_CH".to_string());
            for i in 1..=6u32 {
                out.push(format!("FLTMODE{i}"));
            }
        }
        g if g.starts_with("stream_") => {
            let i: usize = g["stream_".len()..].parse().ok()?;
            if i > 6 {
                return None;
            }
            let suffix = [
                "RAW_SENS", "EXT_STAT", "RC_CHAN", "RAW_CTRL", "POSITION", "EXTRA1", "EXTRA2",
                "EXTRA3", "PARAMS", "ADSB", "OPTIONS",
            ];
            for s in suffix {
                out.push(format!("SR{i}_{s}"));
            }
            for s in suffix {
                out.push(format!("MAV{}_{s}", i + 1));
            }
        }
        "osd_general" => out.push("OSD_*".to_string()),
        "osd_screen_1" => out.push("OSD1_*".to_string()),
        "osd_screen_2" => out.push("OSD2_*".to_string()),
        "osd_screen_3" => out.push("OSD3_*".to_string()),
        "osd_screen_4" => out.push("OSD4_*".to_string()),
        "osd_param_screen_1" => out.push("OSD5_*".to_string()),
        "osd_param_screen_2" => out.push("OSD6_*".to_string()),
        _ => return None,
    }
    Some(out)
}

fn match_minimal_params(specs: &[String], param_names: &[String]) -> Vec<String> {
    let mut ret = Vec::new();
    for spec in specs {
        if let Some(prefix) = spec.strip_suffix('*') {
            for n in param_names {
                if n.starts_with(prefix) {
                    ret.push(n.clone());
                }
            }
        } else if param_names.iter().any(|n| n == spec) {
            ret.push(spec.clone());
        }
    }
    ret
}

// ---------------------------------------------------------------------------
// 传感器参数名（对齐 Param_Helpers.js / HardwareReport.js）
// ---------------------------------------------------------------------------

struct InsNames {
    gyro_offset: [String; 3],
    gyro_id: String,
    gyro_cal_temp: String,
    acc_offset: [String; 3],
    acc_scale: [String; 3],
    acc_id: String,
    acc_cal_temp: String,
    tcal_enabled: String,
    tcal_acc: [[String; 3]; 3],
    tcal_gyr: [[String; 3]; 3],
    pos: [String; 3],
    use_name: String,
}

fn ins_names(index: usize) -> InsNames {
    let idx1 = index + 1;
    let prefix = if idx1 > 3 {
        format!("INS{idx1}")
    } else {
        "INS".to_string()
    };
    let mut num = String::new();
    if idx1 < 4 {
        num = idx1.to_string();
    }
    let full_num = num.clone();
    if idx1 == 1 {
        num.clear();
    }
    let gyro_prefix = format!("{prefix}_GYR{num}");
    let acc_prefix = format!("{prefix}_ACC{num}");
    let tcal_prefix = format!("{prefix}_TCAL{full_num}_");
    let v3 = |p: &str| -> [String; 3] { [format!("{p}X"), format!("{p}Y"), format!("{p}Z")] };
    InsNames {
        gyro_offset: v3(&format!("{gyro_prefix}OFFS_")),
        gyro_id: format!("{gyro_prefix}_ID"),
        gyro_cal_temp: format!("{prefix}_GYR{full_num}_CALTEMP"),
        acc_offset: v3(&format!("{acc_prefix}OFFS_")),
        acc_scale: v3(&format!("{acc_prefix}SCAL_")),
        acc_id: format!("{acc_prefix}_ID"),
        acc_cal_temp: format!("{prefix}_ACC{full_num}_CALTEMP"),
        tcal_enabled: format!("{tcal_prefix}ENABLE"),
        tcal_acc: [
            v3(&format!("{tcal_prefix}ACC1_")),
            v3(&format!("{tcal_prefix}ACC2_")),
            v3(&format!("{tcal_prefix}ACC3_")),
        ],
        tcal_gyr: [
            v3(&format!("{tcal_prefix}GYR1_")),
            v3(&format!("{tcal_prefix}GYR2_")),
            v3(&format!("{tcal_prefix}GYR3_")),
        ],
        pos: v3(&format!("{prefix}_POS{full_num}_")),
        use_name: format!("{prefix}_USE{num}"),
    }
}

struct CompassNames {
    use_name: String,
    offsets: [String; 3],
    diagonals: [String; 3],
    off_diagonals: [String; 3],
    motor: [String; 3],
    scale: String,
    orientation: String,
    external: String,
    id: String,
}

fn compass_names(index: u32) -> CompassNames {
    let suf = if index == 1 {
        String::new()
    } else {
        index.to_string()
    };
    let v3 = |p: &str| -> [String; 3] { [format!("{p}X"), format!("{p}Y"), format!("{p}Z")] };
    CompassNames {
        use_name: format!("COMPASS_USE{suf}"),
        offsets: v3(&format!("COMPASS_OFS{suf}_")),
        diagonals: v3(&format!("COMPASS_DIA{suf}_")),
        off_diagonals: v3(&format!("COMPASS_ODI{suf}_")),
        motor: v3(&format!("COMPASS_MOT{suf}_")),
        scale: format!("COMPASS_SCALE{suf}"),
        orientation: format!("COMPASS_ORIENT{suf}"),
        external: if index == 1 {
            "COMPASS_EXTERNAL".to_string()
        } else {
            format!("COMPASS_EXTERN{index}")
        },
        id: format!("COMPASS_DEV_ID{suf}"),
    }
}

struct BaroNames {
    id: String,
    gnd_press: String,
    wind_enabled: String,
    wind_coeffs: [String; 6],
}

fn baro_names(index: usize) -> BaroNames {
    let prefix = format!("BARO{}_", index + 1);
    let wc = format!("{prefix}WCF_");
    BaroNames {
        id: format!("{prefix}DEVID"),
        gnd_press: format!("{prefix}GND_PRESS"),
        wind_enabled: format!("{wc}ENABLE"),
        wind_coeffs: [
            format!("{wc}FWD"),
            format!("{wc}BCK"),
            format!("{wc}RGT"),
            format!("{wc}LFT"),
            format!("{wc}UP"),
            format!("{wc}DN"),
        ],
    }
}

struct AirspeedNames {
    id: String,
    use_name: String,
    offset: String,
    ratio: String,
    auto_cal: String,
    type_fields: [String; 7],
}

fn airspeed_names(index: usize) -> AirspeedNames {
    let (num, tube_postfix) = if index == 0 {
        (String::new(), "TUBE_ORDER".to_string())
    } else {
        ((index + 1).to_string(), "TUBE_ORDR".to_string())
    };
    let prefix = format!("ARSPD{num}_");
    AirspeedNames {
        id: format!("{prefix}DEVID"),
        use_name: format!("{prefix}USE"),
        offset: format!("{prefix}OFFSET"),
        ratio: format!("{prefix}RATIO"),
        auto_cal: format!("{prefix}AUTOCAL"),
        type_fields: [
            format!("{prefix}TYPE"),
            format!("{prefix}DEVID"),
            format!("{prefix}BUS"),
            format!("{prefix}PIN"),
            format!("{prefix}PSI_RANGE"),
            format!("{prefix}TUBE_{tube_postfix}"),
            format!("{prefix}SKIP_CAL"),
        ],
    }
}

// ---------------------------------------------------------------------------
// DEVID 解码表（DecodeDevID.js）
// ---------------------------------------------------------------------------

const COMPASS_TYPES: &[(u32, &str)] = &[
    (0x01, "HMC5883_OLD"),
    (0x02, "LSM303D"),
    (0x04, "AK8963"),
    (0x05, "BMM150"),
    (0x06, "LSM9DS1"),
    (0x07, "HMC5883"),
    (0x08, "LIS3MDL"),
    (0x09, "AK09916"),
    (0x0A, "IST8310"),
    (0x0B, "ICM20948"),
    (0x0C, "MMC3416"),
    (0x0D, "QMC5883L"),
    (0x0E, "MAG3110"),
    (0x0F, "SITL"),
    (0x10, "IST8308"),
    (0x11, "RM3100_OLD"),
    (0x12, "RM3100"),
    (0x13, "MMC5883"),
    (0x14, "AK09918"),
    (0x15, "AK09915"),
    (0x16, "QMC5883P"),
    (0x17, "BMM350"),
    (0x18, "IIS2MDC"),
    (0x19, "LIS2MDL"),
];

const IMU_TYPES: &[(u32, &str)] = &[
    (0x09, "BMI160"),
    (0x10, "L3G4200D"),
    (0x11, "ACC_LSM303D"),
    (0x12, "ACC_BMA180"),
    (0x13, "ACC_MPU6000"),
    (0x16, "ACC_MPU9250"),
    (0x17, "ACC_IIS328DQ"),
    (0x21, "GYR_MPU6000"),
    (0x22, "GYR_L3GD20"),
    (0x24, "GYR_MPU9250"),
    (0x25, "GYR_I3G4250D"),
    (0x26, "GYR_LSM9DS1"),
    (0x27, "ICM20789"),
    (0x28, "ICM20689"),
    (0x29, "BMI055"),
    (0x2A, "SITL"),
    (0x2B, "BMI088"),
    (0x2C, "ICM20948"),
    (0x2D, "ICM20648"),
    (0x2E, "ICM20649"),
    (0x2F, "ICM20602"),
    (0x30, "ICM20601"),
    (0x31, "ADIS1647x"),
    (0x32, "SERIAL"),
    (0x33, "ICM40609"),
    (0x34, "ICM42688"),
    (0x35, "ICM42605"),
    (0x36, "ICM40605"),
    (0x37, "IIM42652"),
    (0x38, "BMI270"),
    (0x39, "BMI085"),
    (0x3A, "ICM42670"),
    (0x3B, "ICM45686"),
    (0x3C, "SCHA63T"),
    (0x3D, "IIM42653"),
    (0x3E, "LSM6DSV"),
    (0x3F, "ASM330"),
];

const BARO_TYPES: &[(u32, &str)] = &[
    (0x01, "SITL"),
    (0x02, "BMP085"),
    (0x03, "BMP280"),
    (0x04, "BMP388"),
    (0x05, "DPS280"),
    (0x06, "DPS310"),
    (0x07, "FBM320"),
    (0x08, "ICM20789"),
    (0x09, "KELLERLD"),
    (0x0A, "LPS2XH"),
    (0x0B, "MS5611"),
    (0x0C, "SPL06"),
    (0x0D, "DRONECAN"),
    (0x0E, "MSP"),
    (0x0F, "ICP101XX"),
    (0x10, "ICP201XX"),
    (0x11, "MS5607"),
    (0x12, "MS5837_30BA"),
    (0x13, "MS5637"),
    (0x14, "BMP390"),
    (0x15, "BMP581"),
    (0x16, "SPA06"),
    (0x17, "AUAV"),
    (0x18, "MS5837_02BA"),
];

const AIRSPEED_TYPES: &[(u32, &str)] = &[
    (0x01, "SITL"),
    (0x02, "MS4525"),
    (0x03, "MS5525"),
    (0x04, "DLVR"),
    (0x05, "MSP"),
    (0x06, "SDP3X"),
    (0x07, "DRONECAN"),
    (0x08, "ANALOG"),
    (0x09, "NMEA"),
    (0x0A, "ASP5033"),
    (0x0B, "AUAV"),
];

fn lookup_name(table: &[(u32, &'static str)], key: u32) -> &'static str {
    table
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, n)| *n)
        .unwrap_or("Unknown")
}

/// sensor_type: 0 Compass, 1 IMU, 2 Baro, 3 Airspeed（DecodeDevID.js）。
fn decode_devid(id: f64, sensor_type: u32) -> Value {
    let raw = if id.is_finite() && id >= 0.0 {
        id as u64
    } else {
        0
    };
    let bus_type = raw & 0x07;
    let bus = (raw >> 3) & 0x1F;
    let address = (raw >> 8) & 0xFF;
    let devtype = ((raw >> 16) & 0xFFFF) as u32;
    let bus_type_string = match bus_type {
        1 => "I2C",
        2 => "SPI",
        3 => "DRONECAN",
        4 => "SITL",
        5 => "MSP",
        6 => "SERIAL",
        _ => "Unknown",
    };
    let (type_str, name) = match sensor_type {
        0 => ("Compass", lookup_name(COMPASS_TYPES, devtype)),
        1 => ("IMU: ", lookup_name(IMU_TYPES, devtype)),
        2 => ("Baro", lookup_name(BARO_TYPES, devtype)),
        3 => ("Airspeed", lookup_name(AIRSPEED_TYPES, devtype)),
        _ => ("Unknown", "Unknown"),
    };
    if bus_type == 3 {
        json!({
            "type": type_str, "name": name, "bus_type": bus_type_string, "bus_type_index": 3,
            "bus": bus, "address": address, "sensor_id": devtype as i64 - 1
        })
    } else {
        json!({
            "type": type_str, "name": name, "bus_type": bus_type_string, "bus_type_index": bus_type,
            "bus": bus, "address": address, "devtype": devtype
        })
    }
}

fn getp(params: &BTreeMap<String, f64>, name: &str) -> Option<f64> {
    params.get(name).copied()
}

fn pval(params: &BTreeMap<String, f64>, name: &str) -> f64 {
    params.get(name).copied().unwrap_or(0.0)
}

fn vec3_opt(params: &BTreeMap<String, f64>, names: &[String; 3]) -> [Option<f64>; 3] {
    [
        getp(params, &names[0]),
        getp(params, &names[1]),
        getp(params, &names[2]),
    ]
}

fn vec3_or_zero(params: &BTreeMap<String, f64>, names: &[String; 3]) -> [f64; 3] {
    [
        pval(params, &names[0]),
        pval(params, &names[1]),
        pval(params, &names[2]),
    ]
}

/// 上游 param_array_configured：任一元素 != default（JS 里 undefined != default 为真）。
fn vec_configured(vals: &[Option<f64>; 3], default: f64) -> bool {
    vals.iter().any(|v| v.map_or(true, |x| x != default))
}

fn vec_all_present(vals: &[Option<f64>; 3]) -> Option<[f64; 3]> {
    match (vals[0], vals[1], vals[2]) {
        (Some(x), Some(y), Some(z)) => Some([x, y, z]),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 传感器识别（load_ins / load_compass / load_baro / load_airspeed / load_gps / ...）
// ---------------------------------------------------------------------------

/// 某实例消息某健康字段是否全为 1（空序列按上游 array_all_equal 语义返回 true；没有该实例记录则 None）。
fn health_all(log: &LogFile, msg_name: &str, inst: usize, health_fields: &[&str]) -> Option<bool> {
    let fmt = log.format_by_name(msg_name)?;
    let hf = health_fields
        .iter()
        .find(|f| fmt.field_index(f).is_some())?;
    let mut found = false;
    for m in &log.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        let Some(i) = msg_num(log, m, "I") else {
            continue;
        };
        if i as usize != inst {
            continue;
        }
        found = true;
        match msg_num(log, m, hf) {
            Some(v) if v == 1.0 => {}
            _ => return Some(false),
        }
    }
    if found { Some(true) } else { None }
}

#[derive(Debug, Clone)]
struct OffsetEntry {
    name: String,
    kind: &'static str,
    index: u32,
    x: f64,
    y: f64,
    z: f64,
}

impl OffsetEntry {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name, "kind": self.kind, "index": self.index,
            "x": finite_or_null(self.x), "y": finite_or_null(self.y), "z": finite_or_null(self.z)
        })
    }
}

fn build_ins(
    params: &BTreeMap<String, f64>,
    log: Option<&LogFile>,
) -> (Vec<Value>, Vec<OffsetEntry>) {
    let mut out: Vec<Value> = Vec::new();
    let mut offs: Vec<OffsetEntry> = Vec::new();
    for i in 0..5usize {
        let n = ins_names(i);
        let gyro_id = getp(params, &n.gyro_id);
        let acc_id = getp(params, &n.acc_id);
        if gyro_id.is_none() && acc_id.is_none() {
            continue;
        }
        if gyro_id.unwrap_or(f64::NAN) == 0.0 && acc_id.unwrap_or(f64::NAN) == 0.0 {
            continue;
        }
        let g_id = gyro_id.unwrap_or(0.0);
        let a_id = acc_id.unwrap_or(0.0);
        let acc_off = vec3_opt(params, &n.acc_offset);
        let acc_scale = vec3_opt(params, &n.acc_scale);
        let gyro_off = vec3_opt(params, &n.gyro_offset);
        let mut acc_temp = false;
        let mut gyro_temp = false;
        if pval(params, &n.tcal_enabled) > 0.0 {
            for k in 0..3 {
                if vec_configured(&vec3_opt(params, &n.tcal_acc[k]), 0.0) {
                    acc_temp = true;
                }
                if vec_configured(&vec3_opt(params, &n.tcal_gyr[k]), 0.0) {
                    gyro_temp = true;
                }
            }
        }
        let pos = vec3_or_zero(params, &n.pos);
        let mut o = Map::new();
        o.insert("index".into(), json!(i + 1));
        o.insert("gyro_id".into(), finite_or_null(g_id));
        o.insert("acc_id".into(), finite_or_null(a_id));
        o.insert("gyro_device".into(), decode_devid(g_id, 1));
        o.insert("acc_device".into(), decode_devid(a_id, 1));
        o.insert(
            "pos".into(),
            json!([
                finite_or_null(pos[0]),
                finite_or_null(pos[1]),
                finite_or_null(pos[2])
            ]),
        );
        o.insert("use".into(), finite_or_null(pval(params, &n.use_name)));
        o.insert(
            "acc_cal".into(),
            json!(vec_configured(&acc_off, 0.0) || vec_configured(&acc_scale, 1.0)),
        );
        o.insert("gyro_cal".into(), json!(vec_configured(&gyro_off, 0.0)));
        o.insert("acc_temp_cal".into(), json!(acc_temp));
        o.insert("gyro_temp_cal".into(), json!(gyro_temp));
        o.insert(
            "position_offset_set".into(),
            json!(vec_configured(&vec3_opt(params, &n.pos), 0.0)),
        );
        if let Some(l) = log {
            if let Some(h) = health_all(l, "IMU", i, &["AH"]) {
                o.insert("acc_all_healthy".into(), json!(h));
            }
            if let Some(h) = health_all(l, "IMU", i, &["GH"]) {
                o.insert("gyro_all_healthy".into(), json!(h));
            }
        }
        out.push(Value::Object(o));
        if let Some([x, y, z]) = vec_all_present(&vec3_opt(params, &n.pos)) {
            offs.push(OffsetEntry {
                name: format!("IMU {}", i + 1),
                kind: "imu",
                index: (i + 1) as u32,
                x,
                y,
                z,
            });
        }
    }
    (out, offs)
}

fn build_compasses(params: &BTreeMap<String, f64>, log: Option<&LogFile>) -> Vec<Value> {
    let mut slots: Vec<Option<Value>> = vec![None; 7];
    let mut dev_id_start: usize = 0;
    for i in 0..3usize {
        let prio_name = format!("COMPASS_PRIO{}_ID", i + 1);
        let Some(id) = getp(params, &prio_name) else {
            continue;
        };
        if id == 0.0 {
            continue;
        }
        let mut found: Option<u32> = None;
        for j in 1..=3u32 {
            let mut dev = "COMPASS_DEV_ID".to_string();
            if j != 1 {
                dev.push_str(&j.to_string());
            }
            if getp(params, &dev) == Some(id) {
                found = Some(j);
                break;
            }
        }
        let Some(j) = found else { continue };
        let n = compass_names(j);
        let offsets = vec3_opt(params, &n.offsets);
        let diagonals = vec3_opt(params, &n.diagonals);
        let off_diagonals = vec3_opt(params, &n.off_diagonals);
        let motor = vec3_opt(params, &n.motor);
        let mut o = Map::new();
        o.insert("index".into(), json!(i + 1));
        o.insert("id".into(), finite_or_null(id));
        o.insert("full_inst".into(), json!(true));
        o.insert("device".into(), decode_devid(id, 0));
        o.insert("use".into(), finite_or_null(pval(params, &n.use_name)));
        o.insert("external".into(), finite_or_null(pval(params, &n.external)));
        o.insert("offsets_set".into(), json!(vec_configured(&offsets, 0.0)));
        o.insert(
            "matrix_set".into(),
            json!(vec_configured(&diagonals, 1.0) || vec_configured(&off_diagonals, 0.0)),
        );
        o.insert("motor_set".into(), json!(vec_configured(&motor, 0.0)));
        slots[i] = Some(Value::Object(o));
        dev_id_start = i + 1;
    }
    for i in dev_id_start..7usize {
        let inst_num = if i == 0 {
            String::new()
        } else {
            (i + 1).to_string()
        };
        let dev_name = format!("COMPASS_DEV_ID{inst_num}");
        if let Some(id) = getp(params, &dev_name) {
            if id != 0.0 {
                slots[i] = Some(json!({
                    "index": i + 1, "id": finite_or_null(id), "full_inst": false,
                    "device": decode_devid(id, 0)
                }));
            }
        }
    }
    let mut out = Vec::new();
    for (i, slot) in slots.into_iter().enumerate() {
        let Some(mut v) = slot else { continue };
        if let (Some(l), Some(o)) = (log, v.as_object_mut()) {
            if let Some(h) = health_all(l, "MAG", i, &["Health"]) {
                o.insert("all_healthy".into(), json!(h));
            }
        }
        out.push(v);
    }
    out
}

fn build_barometers(params: &BTreeMap<String, f64>, log: Option<&LogFile>) -> Vec<Value> {
    let mut out = Vec::new();
    for i in 0..3usize {
        let n = baro_names(i);
        let Some(id) = getp(params, &n.id) else {
            continue;
        };
        if id == 0.0 {
            continue;
        }
        let mut wind = false;
        if pval(params, &n.wind_enabled) > 0.0 {
            wind = n.wind_coeffs.iter().any(|c| pval(params, c) != 0.0);
        }
        let mut o = Map::new();
        o.insert("index".into(), json!(i + 1));
        o.insert("id".into(), finite_or_null(id));
        o.insert("device".into(), decode_devid(id, 2));
        o.insert("wind_cmp".into(), json!(wind));
        if let Some(l) = log {
            if let Some(h) = health_all(l, "BARO", i, &["Health", "H"]) {
                o.insert("all_healthy".into(), json!(h));
            }
        }
        out.push(Value::Object(o));
    }
    out
}

fn build_airspeed(params: &BTreeMap<String, f64>, log: Option<&LogFile>) -> Vec<Value> {
    let mut out = Vec::new();
    for i in 0..6usize {
        let n = airspeed_names(i);
        let Some(id) = getp(params, &n.id) else {
            continue;
        };
        if id == 0.0 {
            continue;
        }
        let mut o = Map::new();
        o.insert("index".into(), json!(i + 1));
        o.insert("id".into(), finite_or_null(id));
        o.insert("device".into(), decode_devid(id, 3));
        o.insert("use".into(), finite_or_null(pval(params, &n.use_name)));
        if let Some(l) = log {
            if let Some(h) = health_all(l, "ARSP", i, &["H"]) {
                o.insert("all_healthy".into(), json!(h));
            }
        }
        out.push(Value::Object(o));
    }
    out
}

fn gps_type_name(t: u32) -> Option<&'static str> {
    Some(match t {
        0 => "None",
        1 => "AUTO",
        2 => "uBlox",
        5 => "NMEA",
        6 => "SiRF",
        7 => "HIL",
        8 => "SwiftNav",
        9 => "DroneCAN",
        10 => "SBF",
        11 => "GSOF",
        13 => "ERB",
        14 => "MAV",
        15 => "NOVA",
        16 => "HemisphereNMEA",
        17 => "uBlox-MovingBaseline-Base",
        18 => "uBlox-MovingBaseline-Rover",
        19 => "MSP",
        20 => "AllyStar",
        21 => "ExternalAHRS",
        22 => "DroneCAN-MovingBaseline-Base",
        23 => "DroneCAN-MovingBaseline-Rover",
        24 => "UnicoreNMEA",
        25 => "UnicoreMovingBaselineNMEA",
        26 => "SBF-DualAntenna",
        _ => return None,
    })
}

/// 从 MSG 中提取 GPS n 的设备名：上游正则 /(?<=GPS\s)(\d+)/ 与 /(?<=as\s)(\S+)/i。
fn gps_device_names(log: &LogFile) -> [Option<String>; 2] {
    let mut out: [Option<String>; 2] = [None, None];
    let fmt = log.format_by_name("MSG");
    let Some(fmt) = fmt else { return out };
    for m in &log.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        let Some(text) = msg_str(log, m, "Message") else {
            continue;
        };
        if !text.starts_with("GPS") {
            continue;
        }
        let Some(num) = parse_gps_number(&text) else {
            continue;
        };
        let Some(dev) = parse_gps_as_device(&text) else {
            continue;
        };
        if num >= 1 && num <= 2 {
            out[num - 1] = Some(dev);
        }
    }
    out
}

fn parse_gps_number(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("GPS")?;
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

/// 找形如 " as <token>"（忽略大小写），返回 token。
fn parse_gps_as_device(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut i = 0usize;
    while i + 3 <= lb.len() {
        if lb[i] == b'a' && lb[i + 1] == b's' && lb[i + 2].is_ascii_whitespace() {
            let prev_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if prev_ws {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j > start {
                    return Some(text[start..j].to_string());
                }
            }
        }
        i += 1;
    }
    None
}

fn build_gps(params: &BTreeMap<String, f64>, log: Option<&LogFile>) -> Vec<Value> {
    let devices = log.map(gps_device_names).unwrap_or([None, None]);
    let mut out = Vec::new();
    for i in 0..2usize {
        let index = if i == 0 {
            String::new()
        } else {
            (i + 1).to_string()
        };
        let type_name = format!("GPS_TYPE{index}");
        let (typ, pos_prefix, node_name, mb_prefix): (f64, String, String, String) =
            if let Some(t) = getp(params, &type_name) {
                (
                    t,
                    format!("GPS_POS{}_", i + 1),
                    format!("GPS_CAN_NODEID{}", i + 1),
                    format!("GPS_MB{}_", i + 1),
                )
            } else {
                let np = format!("GPS{}", i + 1);
                let nt = format!("{np}_TYPE");
                let Some(t) = getp(params, &nt) else { continue };
                (
                    t,
                    format!("{np}_POS_"),
                    format!("{np}_CAN_NODEID"),
                    format!("{np}_MB_"),
                )
            };
        if typ == 0.0 {
            continue;
        }
        let pn = [
            format!("{pos_prefix}X"),
            format!("{pos_prefix}Y"),
            format!("{pos_prefix}Z"),
        ];
        let pos = vec3_or_zero(params, &pn);
        let node_id = getp(params, &node_name);
        let mb_type = getp(params, &format!("{mb_prefix}TYPE"));
        let moving_base: Option<[f64; 3]> = if mb_type == Some(1.0) {
            let mn = [
                format!("{mb_prefix}OFS_X"),
                format!("{mb_prefix}OFS_Y"),
                format!("{mb_prefix}OFS_Z"),
            ];
            vec_all_present(&vec3_opt(params, &mn))
        } else {
            None
        };
        out.push(json!({
            "index": i + 1,
            "type": finite_or_null(typ),
            "type_name": gps_type_name(typ as u32),
            "device": devices[i],
            "node_id": node_id.map(finite_or_null).unwrap_or(Value::Null),
            "pos": [finite_or_null(pos[0]), finite_or_null(pos[1]), finite_or_null(pos[2])],
            "moving_base": moving_base.map(|b| json!([finite_or_null(b[0]), finite_or_null(b[1]), finite_or_null(b[2])])).unwrap_or(Value::Null)
        }));
    }
    out
}

fn build_rangefinder(params: &BTreeMap<String, f64>) -> (Vec<Value>, Vec<OffsetEntry>) {
    let mut out = Vec::new();
    let mut offs = Vec::new();
    for i in 0..10usize {
        let idx = if i == 9 {
            "A".to_string()
        } else {
            (i + 1).to_string()
        };
        let prefix = format!("RNGFND{idx}_");
        let Some(typ) = getp(params, &format!("{prefix}TYPE")) else {
            continue;
        };
        if typ == 0.0 {
            continue;
        }
        let names = [
            format!("{prefix}POS_X"),
            format!("{prefix}POS_Y"),
            format!("{prefix}POS_Z"),
        ];
        let vals = vec3_opt(params, &names);
        let pos = vec3_or_zero(params, &names);
        out.push(json!({
            "index": i + 1, "type": finite_or_null(typ),
            "pos": [finite_or_null(pos[0]), finite_or_null(pos[1]), finite_or_null(pos[2])]
        }));
        if let Some([x, y, z]) = vec_all_present(&vals) {
            offs.push(OffsetEntry {
                name: format!("Rangefinder {}", i + 1),
                kind: "rangefinder",
                index: (i + 1) as u32,
                x,
                y,
                z,
            });
        }
    }
    (out, offs)
}

fn build_flow(params: &BTreeMap<String, f64>) -> (Vec<Value>, Vec<OffsetEntry>) {
    let mut out = Vec::new();
    let mut offs = Vec::new();
    let Some(typ) = getp(params, "FLOW_TYPE") else {
        return (out, offs);
    };
    if typ == 0.0 {
        return (out, offs);
    }
    let names = [
        "FLOW_POS_X".to_string(),
        "FLOW_POS_Y".to_string(),
        "FLOW_POS_Z".to_string(),
    ];
    let vals = vec3_opt(params, &names);
    let pos = vec3_or_zero(params, &names);
    out.push(json!({"index": 1, "type": finite_or_null(typ), "pos": [finite_or_null(pos[0]), finite_or_null(pos[1]), finite_or_null(pos[2])]}));
    if let Some([x, y, z]) = vec_all_present(&vals) {
        offs.push(OffsetEntry {
            name: "FLOW 1".to_string(),
            kind: "flow",
            index: 1,
            x,
            y,
            z,
        });
    }
    (out, offs)
}

fn build_viso(params: &BTreeMap<String, f64>) -> (Vec<Value>, Vec<OffsetEntry>) {
    let mut out = Vec::new();
    let mut offs = Vec::new();
    let Some(typ) = getp(params, "VISO_TYPE") else {
        return (out, offs);
    };
    if typ == 0.0 {
        return (out, offs);
    }
    let names = [
        "VISO_POS_X".to_string(),
        "VISO_POS_Y".to_string(),
        "VISO_POS_Z".to_string(),
    ];
    let vals = vec3_opt(params, &names);
    let pos = vec3_or_zero(params, &names);
    out.push(json!({"index": 1, "type": finite_or_null(typ), "pos": [finite_or_null(pos[0]), finite_or_null(pos[1]), finite_or_null(pos[2])]}));
    if let Some([x, y, z]) = vec_all_present(&vals) {
        offs.push(OffsetEntry {
            name: "VISO 1".to_string(),
            kind: "viso",
            index: 1,
            x,
            y,
            z,
        });
    }
    (out, offs)
}

/// DroneCAN 设备：按 (Driver, NodeId) 去重，字段对齐 load_can。
fn build_can(log: &LogFile) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(fmt) = log.format_by_name("CAND") else {
        return out;
    };
    let has_driver = fmt.field_index("Driver").is_some();
    let tid = fmt.type_id;
    let mut keys: Vec<(String, u32)> = Vec::new();
    let mut entries: HashMap<(String, u32), Vec<Value>> = HashMap::new();
    for m in &log.messages {
        if m.type_id != tid {
            continue;
        }
        let node = msg_num(log, m, "NodeId")
            .or_else(|| msg_num(log, m, "I"))
            .unwrap_or(0.0) as u32;
        let (driver_key, driver_json) = if has_driver {
            let d = msg_num(log, m, "Driver").unwrap_or(0.0);
            (js_num_key(d), finite_or_null(d))
        } else {
            ("all".to_string(), json!("all"))
        };
        let Some(name) = msg_str(log, m, "Name") else {
            continue;
        };
        let major = msg_num(log, m, "Major").unwrap_or(0.0);
        let minor = msg_num(log, m, "Minor").unwrap_or(0.0);
        let version = format!("{}.{}", js_num_key(major), js_num_key(minor));
        let uid1 = match log.field(m, "UID1") {
            Some(logparse::FieldValue::I64(v)) => v as u64,
            Some(logparse::FieldValue::F64(v)) => v as u64,
            _ => 0,
        };
        let uid2 = match log.field(m, "UID2") {
            Some(logparse::FieldValue::I64(v)) => v as u64,
            Some(logparse::FieldValue::F64(v)) => v as u64,
            _ => 0,
        };
        let ver_raw = msg_num(log, m, "Version").unwrap_or(0.0);
        let hash = format!("{:08x}", ver_raw as u64);
        let key = (driver_key.clone(), node);
        let list = entries.entry(key.clone()).or_insert_with(|| {
            keys.push(key.clone());
            Vec::new()
        });
        let exists = list.iter().any(|v| {
            v.get("name")
                .and_then(Value::as_str)
                .map(|s| s == name)
                .unwrap_or(false)
                && v.get("version")
                    .and_then(Value::as_str)
                    .map(|s| s == version)
                    .unwrap_or(false)
                && v.get("uid1")
                    .and_then(Value::as_u64)
                    .map(|x| x == uid1)
                    .unwrap_or(false)
                && v.get("uid2")
                    .and_then(Value::as_u64)
                    .map(|x| x == uid2)
                    .unwrap_or(false)
                && v.get("hash")
                    .and_then(Value::as_str)
                    .map(|s| s == hash)
                    .unwrap_or(false)
        });
        if !exists {
            list.push(json!({
                "driver": driver_json, "node_id": node, "name": name, "version": version,
                "uid1": uid1, "uid2": uid2,
                "uid1_hex": format!("0x{uid1:x}"), "uid2_hex": format!("0x{uid2:x}"),
                "hash": hash
            }));
        }
    }
    for k in keys {
        if let Some(list) = entries.remove(&k) {
            out.extend(list);
        }
    }
    out
}

fn build_iomcu(log: &LogFile) -> Option<Value> {
    let fmt = log.format_by_name("IOMC")?;
    if log.count_of_type(fmt.type_id) == 0 {
        return None;
    }
    let fields = [
        ("status_read_errors", "RSErr"),
        ("fc_errors", "Nerr"),
        ("iomcu_errors", "Nerr2"),
        ("delayed_packets", "NDel"),
    ];
    let mut max: [Option<f64>; 4] = [None; 4];
    for m in &log.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        for (k, &(_, field)) in fields.iter().enumerate() {
            if let Some(v) = msg_num(log, m, field) {
                if v.is_finite() {
                    max[k] = Some(match max[k] {
                        Some(x) => x.max(v),
                        None => v,
                    });
                }
            }
        }
    }
    let mut o = Map::new();
    for (k, (name, _)) in fields.iter().enumerate() {
        o.insert(
            (*name).to_string(),
            max[k].map(finite_or_null).unwrap_or(Value::Null),
        );
    }
    Some(Value::Object(o))
}

pub(crate) fn has_watchdog(log: &LogFile) -> bool {
    log.count_of("WDOG") > 0
}

/// 内嵌 FILE 记录里是否有 crash_dump.bin（LogFinder 与报告共用）。
pub(crate) fn has_crash_dump(log: &LogFile) -> bool {
    let Some(fmt) = log.format_by_name("FILE") else {
        return false;
    };
    for m in &log.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        if let Some(n) = msg_str(log, m, "FileName") {
            if n.ends_with("crash_dump.bin") {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// 机型 / 舵机输出
// ---------------------------------------------------------------------------

struct VehicleInfo {
    key: &'static str,
    label: String,
    frame_params: Vec<&'static str>,
}

fn build_vehicle(build_type: Option<u32>, params: &BTreeMap<String, f64>) -> Option<VehicleInfo> {
    let bt = build_type?;
    let (key, mut label): (&'static str, String) = match bt {
        1 => ("Rover", "Rover".to_string()),
        2 => ("Copter", "Copter".to_string()),
        3 => ("Plane", "Plane".to_string()),
        4 => ("AntennaTracker", "Antenna Tracker".to_string()),
        7 => ("Sub", "Sub".to_string()),
        12 => ("Blimp", "Blimp".to_string()),
        13 => ("Copter", "Helicopter".to_string()),
        _ => return None,
    };
    let mut frame_params: Vec<&'static str> = Vec::new();
    match key {
        "Copter" | "Rover" => {
            frame_params = vec!["FRAME_CLASS", "FRAME_TYPE"];
            if key == "Copter" {
                let fc = pval(params, "FRAME_CLASS");
                if fc == 6.0 || fc == 11.0 {
                    frame_params = vec!["FRAME_CLASS"];
                }
            }
        }
        "Plane" => {
            if pval(params, "Q_ENABLE") > 0.0 {
                label = "QuadPlane".to_string();
                if pval(params, "Q_TILT_ENABLE") > 0.0 {
                    label.push_str(", tilt-rotor");
                }
                if pval(params, "Q_TAILSIT_ENABLE") > 0.0 {
                    label.push_str(", tailsitter");
                }
                frame_params = vec!["Q_FRAME_CLASS", "Q_FRAME_TYPE"];
            }
        }
        "Sub" => frame_params = vec!["FRAME_CONFIG"],
        _ => {}
    }
    Some(VehicleInfo {
        key,
        label,
        frame_params,
    })
}

fn build_frame(meta: &Value, v: &VehicleInfo, params: &BTreeMap<String, f64>) -> Vec<Value> {
    let mut out = Vec::new();
    for p in &v.frame_params {
        if let Some(val) = getp(params, p) {
            let label = value_name(meta, v.key, p, val).unwrap_or_else(|| js_num_key(val));
            out.push(json!({"name": p, "value": finite_or_null(val), "label": label}));
        }
    }
    out
}

struct CanDriver {
    driver: u32,
    esc: u64,
    esc_offset: f64,
    servo: u64,
    himark: bool,
}

fn servo_value_string(v: f64) -> String {
    js_num_key(v)
}

fn build_outputs(
    meta: &Value,
    vehicle_key: Option<&str>,
    params: &BTreeMap<String, f64>,
) -> Option<Value> {
    let mut can_drivers: Vec<CanDriver> = Vec::new();
    for driver in 1..=3u32 {
        let mut assigned = false;
        for port in 1..=3u32 {
            let name = format!("CAN_P{port}_DRIVER");
            if getp(params, &name) == Some(driver as f64) {
                assigned = true;
            }
        }
        let prefix = format!("CAN_D{driver}_");
        let proto = getp(params, &format!("{prefix}PROTOCOL"));
        if !assigned || proto != Some(1.0) {
            continue;
        }
        can_drivers.push(CanDriver {
            driver,
            esc: pval(params, &format!("{prefix}UC_ESC_BM")) as u64,
            esc_offset: pval(params, &format!("{prefix}UC_ESC_OF")),
            servo: pval(params, &format!("{prefix}UC_SRV_BM")) as u64,
            himark: (pval(params, &format!("{prefix}UC_OPTION")) as u64 & (1 << 6)) != 0,
        });
    }
    let num_outputs: u32 = if pval(params, "SERVO_32_ENABLE") > 0.0 {
        32
    } else {
        16
    };
    let meta_ok = vehicle_key
        .map(|k| meta.get(k).map(|m| m.is_object()).unwrap_or(false))
        .unwrap_or(false);
    let mut rows: Vec<Value> = Vec::new();
    let mut any_func = false;
    for i in 1..=num_outputs {
        let name = format!("SERVO{i}_FUNCTION");
        let Some(value) = getp(params, &name) else {
            rows.push(json!({"output": i, "function": "", "function_value": null, "can": ""}));
            continue;
        };
        any_func = true;
        let func = if meta_ok {
            let vk = vehicle_key.unwrap_or("");
            match value_name(meta, vk, "SERVO1_FUNCTION", value) {
                Some(nm) if nm != servo_value_string(value) => {
                    format!("{nm} ({})", servo_value_string(value))
                }
                _ => format!("Unknown ({})", servo_value_string(value)),
            }
        } else {
            servo_value_string(value)
        };
        let mut can_parts: Vec<String> = Vec::new();
        if value >= 0.0 {
            for d in &can_drivers {
                let bit: u64 = 1u64 << (i - 1);
                let esc_index = (i as i64 - 1) - d.esc_offset as i64;
                if (d.esc & bit) != 0 && esc_index >= 0 && esc_index < 20 {
                    can_parts.push(format!("Driver {} ESC index {}", d.driver, esc_index));
                }
                if (d.servo & bit) != 0 && !d.himark {
                    can_parts.push(format!("Driver {} actuator ID {}", d.driver, i));
                }
                if (d.servo & bit) != 0 && d.himark && i <= 17 {
                    can_parts.push(format!("Driver {} Himark servo {}", d.driver, i - 1));
                }
            }
        }
        rows.push(json!({"output": i, "function": func, "function_value": finite_or_null(value), "can": can_parts.join(", ")}));
    }
    if !any_func {
        return None;
    }
    Some(json!({"servo_count": num_outputs, "rows": rows}))
}

// ---------------------------------------------------------------------------
// 航点 / 围栏 / Rally（load_waypoints）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct WpItem {
    command_total: u32,
    sequence: u32,
    command: u32,
    param1: f64,
    param2: f64,
    param3: f64,
    param4: f64,
    latitude: f64,
    longitude: f64,
    altitude: f64,
    frame: u32,
}

impl WpItem {
    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("sequence".into(), json!(self.sequence));
        o.insert("command".into(), json!(self.command));
        o.insert("param1".into(), finite_or_null(self.param1));
        o.insert("param2".into(), finite_or_null(self.param2));
        o.insert("param3".into(), finite_or_null(self.param3));
        o.insert("param4".into(), finite_or_null(self.param4));
        o.insert("latitude".into(), finite_or_null(self.latitude));
        o.insert("longitude".into(), finite_or_null(self.longitude));
        o.insert("altitude".into(), finite_or_null(self.altitude));
        o.insert("frame".into(), json!(self.frame));
        Value::Object(o)
    }
}

struct Mission {
    command_total: u32,
    slots: BTreeMap<u32, WpItem>,
}

fn group_items(items: Vec<WpItem>) -> Vec<Mission> {
    let mut missions: Vec<Mission> = Vec::new();
    for item in items {
        let need_new = match missions.last() {
            None => true,
            Some(m) => match m.slots.get(&item.sequence) {
                None => false,
                Some(prev) => prev != &item,
            },
        };
        if need_new {
            missions.push(Mission {
                command_total: item.command_total,
                slots: BTreeMap::new(),
            });
        }
        if let Some(m) = missions.last_mut() {
            m.slots.insert(item.sequence, item);
        }
    }
    missions
}

fn qgc_text(m: &Mission) -> String {
    let mut s = String::from("QGC WPL 110\n");
    for it in m.slots.values() {
        s.push_str(&format!(
            "{}\t0\t{}\t{}\t{:.8}\t{:.8}\t{:.8}\t{:.8}\t{:.8}\t{:.8}\t{:.6}\t1\n",
            it.sequence,
            it.frame,
            it.command,
            it.param1,
            it.param2,
            it.param3,
            it.param4,
            it.latitude,
            it.longitude,
            it.altitude
        ));
    }
    s
}

fn missions_to_json(missions: &[Mission], prefix: &str, warnings: &mut Vec<String>) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, m) in missions.iter().enumerate() {
        let count = m.slots.len() as u32;
        let incomplete = m.command_total != count;
        if incomplete {
            warnings.push(i18n::tr!(
                "be.lt_review.hardware_report.warn_mission_incomplete",
                "prefix" => prefix,
                "index" => i,
                "total" => m.command_total,
                "count" => count
            ));
        }
        out.push(json!({
            "name": format!("{prefix}_{i}.txt"),
            "command_total": m.command_total,
            "item_count": count,
            "incomplete": incomplete,
            "items": m.slots.values().map(WpItem::to_json).collect::<Vec<_>>(),
            "text": qgc_text(m)
        }));
    }
    out
}

fn extract_waypoints(
    log: &LogFile,
    ctl: &mut Ctl<'_>,
    warnings: &mut Vec<String>,
) -> Result<Option<Value>, ToolError> {
    let mut missions_items: Vec<WpItem> = Vec::new();
    let mut fence_items: Vec<WpItem> = Vec::new();
    let mut rally_items: Vec<WpItem> = Vec::new();
    let mut any = false;

    if let Some(fmt) = log.format_by_name("CMD") {
        any = true;
        let tid = fmt.type_id;
        let mut n = 0u64;
        for m in &log.messages {
            if m.type_id != tid {
                continue;
            }
            n += 1;
            if n % 1024 == 0 {
                ctl.checkpoint()?;
            }
            let command_total = msg_num(log, m, "CTot").unwrap_or(0.0) as u32;
            let sequence = msg_num(log, m, "CNum").unwrap_or(0.0) as u32;
            let command = msg_num(log, m, "CId").unwrap_or(0.0) as u32;
            let p = |name: &str| msg_num(log, m, name).unwrap_or(0.0);
            missions_items.push(WpItem {
                command_total,
                sequence,
                command,
                param1: p("Prm1"),
                param2: p("Prm2"),
                param3: p("Prm3"),
                param4: p("Prm4"),
                latitude: p("Lat"),
                longitude: p("Lng"),
                altitude: p("Alt"),
                frame: p("Frame") as u32,
            });
        }
    }

    if let Some(fmt) = log.format_by_name("FNCE") {
        any = true;
        let tid = fmt.type_id;
        let mut n = 0u64;
        for m in &log.messages {
            if m.type_id != tid {
                continue;
            }
            n += 1;
            if n % 1024 == 0 {
                ctl.checkpoint()?;
            }
            let typ = msg_num(log, m, "Type").unwrap_or(0.0) as u32;
            let count = msg_num(log, m, "Count").unwrap_or(0.0);
            let radius = msg_num(log, m, "Radius").unwrap_or(0.0);
            let (command, p1) = match typ {
                98 => (5001u32, count),
                97 => (5002, count),
                95 => (5000, 0.0),
                93 => (5004, radius),
                92 => (5003, radius),
                _ => continue,
            };
            fence_items.push(WpItem {
                command_total: msg_num(log, m, "Tot").unwrap_or(0.0) as u32,
                sequence: msg_num(log, m, "Seq").unwrap_or(0.0) as u32 + 1,
                command,
                param1: p1,
                param2: 0.0,
                param3: 0.0,
                param4: 0.0,
                latitude: msg_num(log, m, "Lat").unwrap_or(0.0),
                longitude: msg_num(log, m, "Lng").unwrap_or(0.0),
                altitude: 0.0,
                frame: 0,
            });
        }
    }

    if let Some(fmt) = log.format_by_name("RALY") {
        any = true;
        let tid = fmt.type_id;
        let mut n = 0u64;
        for m in &log.messages {
            if m.type_id != tid {
                continue;
            }
            n += 1;
            if n % 1024 == 0 {
                ctl.checkpoint()?;
            }
            let mut alt_frame: u32 = 3;
            if let Some(flags) = msg_num(log, m, "Flags") {
                let flags = flags.max(0.0) as u64;
                if (flags & 0b0000100) != 0 {
                    let ap = (flags & 0b00011000) >> 3;
                    match ap {
                        0 => alt_frame = 0,
                        1 => alt_frame = 3,
                        2 => continue,
                        3 => alt_frame = 10,
                        _ => {}
                    }
                }
            }
            rally_items.push(WpItem {
                command_total: msg_num(log, m, "Tot").unwrap_or(0.0) as u32,
                sequence: msg_num(log, m, "Seq").unwrap_or(0.0) as u32 + 1,
                command: 5100,
                param1: 0.0,
                param2: 0.0,
                param3: 0.0,
                param4: 0.0,
                latitude: msg_num(log, m, "Lat").unwrap_or(0.0),
                longitude: msg_num(log, m, "Lng").unwrap_or(0.0),
                altitude: msg_num(log, m, "Alt").unwrap_or(0.0),
                frame: alt_frame,
            });
        }
    }

    if !any {
        return Ok(None);
    }
    let missions = group_items(missions_items);
    let fences = group_items(fence_items);
    let rally = group_items(rally_items);
    Ok(Some(json!({
        "missions": missions_to_json(&missions, "waypoints", warnings),
        "fences": missions_to_json(&fences, "fence", warnings),
        "rally": missions_to_json(&rally, "rally", warnings),
    })))
}

// ---------------------------------------------------------------------------
// 内嵌文件（processFiles 的修正版：按 Length 取原始字节，保留 NUL）
// ---------------------------------------------------------------------------

fn extract_files(
    log: &LogFile,
    opts: &Options,
    ctl: &mut Ctl<'_>,
    warnings: &mut Vec<String>,
) -> Result<Option<Vec<Value>>, ToolError> {
    if !opts.include_files {
        return Ok(None);
    }
    let Some(fmt) = log.format_by_name("FILE") else {
        return Ok(None);
    };
    let tid = fmt.type_id;
    let has_len = fmt.field_index("Length").is_some();
    let mut order: Vec<String> = Vec::new();
    let mut data: HashMap<String, Vec<u8>> = HashMap::new();
    let mut seen = 0u64;
    for m in &log.messages {
        if m.type_id != tid {
            continue;
        }
        seen += 1;
        if seen % 1024 == 0 {
            ctl.checkpoint()?;
        }
        let Some(name) = msg_str(log, m, "FileName") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let Some(logparse::FieldValue::Bytes(raw)) = log.field(m, "Data") else {
            continue;
        };
        let chunk_len = if has_len {
            let len = msg_num(log, m, "Length").unwrap_or(raw.len() as f64);
            if len.is_finite() && len >= 0.0 {
                (len as usize).min(raw.len())
            } else {
                raw.len()
            }
        } else {
            // 无 Length 字段时退回上游语义：去掉尾部 NUL。
            raw.iter()
                .rposition(|&b| b != 0)
                .map(|i| i + 1)
                .unwrap_or(0)
        };
        if !data.contains_key(&name) {
            order.push(name.clone());
            data.insert(name.clone(), Vec::new());
        }
        if let Some(buf) = data.get_mut(&name) {
            buf.extend_from_slice(&raw[..chunk_len]);
        }
    }
    if order.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    for name in order {
        let bytes = data.remove(&name).unwrap_or_default();
        let size = bytes.len();
        let crash = name.ends_with("crash_dump.bin");
        let mut o = Map::new();
        o.insert("name".into(), json!(name));
        o.insert("size".into(), json!(size));
        o.insert("crash_dump".into(), json!(crash));
        let omit = !opts.include_file_content || size as u64 > opts.max_file_bytes;
        if omit {
            if size as u64 > opts.max_file_bytes {
                warnings.push(i18n::tr!(
                    "be.lt_review.hardware_report.warn_embedded_file_too_large",
                    "name" => name,
                    "size" => size
                ));
            }
            o.insert("encoding".into(), json!("omitted"));
            o.insert("content_omitted".into(), json!(true));
        } else if !bytes.contains(&0) {
            match String::from_utf8(bytes) {
                Ok(text) => {
                    o.insert("encoding".into(), json!("utf8"));
                    o.insert("text".into(), json!(text));
                    o.insert("content_omitted".into(), json!(false));
                }
                Err(e) => {
                    let bytes = e.into_bytes();
                    o.insert("encoding".into(), json!("base64"));
                    o.insert("base64".into(), json!(b64_encode(&bytes)));
                    o.insert("content_omitted".into(), json!(false));
                }
            }
        } else {
            o.insert("encoding".into(), json!("base64"));
            o.insert("base64".into(), json!(b64_encode(&bytes)));
            o.insert("content_omitted".into(), json!(false));
        }
        out.push(Value::Object(o));
    }
    Ok(Some(out))
}

fn build_log_stats(log: &LogFile, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let mut counts: HashMap<u16, (u64, u64)> = HashMap::new();
    let mut i = 0u64;
    for m in &log.messages {
        i += 1;
        if i % 8192 == 0 {
            ctl.checkpoint()?;
        }
        let e = counts.entry(m.type_id).or_insert((0, 0));
        e.0 += 1;
        e.1 += m.len as u64;
    }
    let mut messages: Vec<(String, u64, u64)> = counts
        .into_iter()
        .filter_map(|(tid, (c, b))| log.format_by_id(tid).map(|f| (f.name.clone(), c, b)))
        .collect();
    messages.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let start_ms = extract_start_time_ms(log);
    Ok(json!({
        "duration_s": finite_or_null(log.duration_s()),
        "start_time_utc": start_ms.map(unix_ms_to_iso),
        "start_time_unix_ms": start_ms,
        "records": log.stats.total_records,
        "data_records": log.stats.data_records,
        "formats": log.formats.len(),
        "messages": messages.into_iter().map(|(n, c, b)| json!({"name": n, "count": c, "bytes": b})).collect::<Vec<_>>()
    }))
}

// ---------------------------------------------------------------------------
// GPS 起始时间（extractStartTime）
// ---------------------------------------------------------------------------

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant 的 civil_from_days 算法（days since 1970-01-01）。
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

fn civil_from_unix_ms(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (y, mo, d) = civil_from_days(days);
    let h = (rem / 3_600_000) as u32;
    let mi = ((rem % 3_600_000) / 60_000) as u32;
    let s = ((rem % 60_000) / 1000) as u32;
    let milli = (rem % 1000) as u32;
    (y, mo, d, h, mi, s, milli)
}

/// Unix 毫秒 → UTC ISO-8601（毫秒精度，Z 结尾）。
pub(crate) fn unix_ms_to_iso(ms: i64) -> String {
    let (y, mo, d, h, mi, s, milli) = civil_from_unix_ms(ms);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
}

/// GPS-UTC 闰秒（等于 TAI-UTC-19，来源同上游 leapSecondsGPS 表）。
fn gps_utc_leap_seconds(year: i64, month: u32) -> i64 {
    let yyyymm = year * 100 + i64::from(month);
    if yyyymm >= 201701 {
        18
    } else if yyyymm >= 201507 {
        17
    } else if yyyymm >= 201207 {
        16
    } else if yyyymm >= 200901 {
        15
    } else if yyyymm >= 200601 {
        14
    } else if yyyymm >= 199901 {
        13
    } else if yyyymm >= 199707 {
        12
    } else if yyyymm >= 199601 {
        11
    } else if yyyymm >= 199407 {
        10
    } else if yyyymm >= 199307 {
        9
    } else if yyyymm >= 199207 {
        8
    } else if yyyymm >= 199101 {
        7
    } else if yyyymm >= 199001 {
        6
    } else if yyyymm >= 198801 {
        5
    } else {
        0
    }
}

/// 上游 parser.extractStartTime()：最早一条带 Q 型 TimeUS 的记录作为日志起点，取最早有效 3D GPS 定位的
/// GPS 周+周内毫秒，减去 (GPS TimeUS - 日志起点)，再扣 GPS-UTC 闰秒，返回 Unix 毫秒。
pub(crate) fn extract_start_time_ms(log: &LogFile) -> Option<i64> {
    let mut start_time_us: Option<u64> = None;
    for m in &log.messages {
        let Some(fmt) = log.format_by_id(m.type_id) else {
            continue;
        };
        let has_q_timeus = fmt
            .fields
            .iter()
            .any(|f| f.name.eq_ignore_ascii_case("TimeUS") && f.kind == FieldKind::U64);
        if has_q_timeus {
            start_time_us = Some(m.time_us);
            break;
        }
    }
    let start_time_us = start_time_us?;

    let mut best: Option<(u64, f64, f64)> = None;
    for m in &log.messages {
        let Some(fmt) = log.format_by_id(m.type_id) else {
            continue;
        };
        // 上游在新固件按 GPS 实例遍历，旧固件只看 GPS；这里接受 GPS / GPS2。
        if fmt.name != "GPS" && fmt.name != "GPS2" {
            continue;
        }
        let Some(status) = msg_num(log, m, "Status") else {
            continue;
        };
        let Some(weeks) = msg_num(log, m, "GWk") else {
            continue;
        };
        let Some(ms) = msg_num(log, m, "GMS") else {
            continue;
        };
        if status >= 3.0 && weeks > 1000.0 && ms > 0.0 {
            if best.map_or(true, |(t, _, _)| m.time_us < t) {
                best = Some((m.time_us, weeks, ms));
            }
        }
    }
    let (gps_time_us, weeks, ms) = best?;
    let gps_ms = weeks * 604_800_000.0 + ms;
    let log_start_offset_ms = (gps_time_us as f64 - start_time_us as f64) * 0.001;
    let unix_ms_f = 315_964_800_000.0 + gps_ms - log_start_offset_ms;
    let unix_ms = unix_ms_f.trunc() as i64;
    let (y, mo, _, _, _, _, _) = civil_from_unix_ms(unix_ms);
    let leap = gps_utc_leap_seconds(y, mo);
    Some(unix_ms - leap * 1000)
}

// ---------------------------------------------------------------------------
// 参数集
// ---------------------------------------------------------------------------

const SKIP_ALWAYS: &[&str] = &[
    "STAT_BOOTCNT",
    "STAT_FLTTIME",
    "STAT_RUNTIME",
    "STAT_RESET",
    "STAT_FLTCNT",
    "STAT_DISTFLWN",
    "SYS_NUM_RESETS",
    "FORMAT_VERSION",
    "MIS_TOTAL",
    "FENCE_TOTAL",
    "RALLY_TOTAL",
];

fn map_to_json(m: &BTreeMap<String, f64>) -> Value {
    let mut o = Map::new();
    for (k, v) in m {
        o.insert(k.clone(), finite_or_null(*v));
    }
    Value::Object(o)
}

fn param_set_json(
    m: &BTreeMap<String, f64>,
    opts: &Options,
    extra: Option<(&str, Value)>,
) -> Value {
    let mut o = Map::new();
    o.insert("count".into(), json!(m.len()));
    o.insert("text".into(), json!(param_text(m)));
    if let Some((k, v)) = extra {
        if k == "note" || k == "available" || k == "base" {
            o.insert(k.into(), v);
        } else if k == "values" && opts.include_param_values {
            o.insert("values".into(), map_to_json(m));
        } else {
            o.insert(k.into(), v);
        }
    }
    if opts.include_param_values {
        o.insert("values".into(), map_to_json(m));
    } else {
        o.insert("values".into(), Value::Null);
    }
    Value::Object(o)
}

fn build_param_sets(st: &ParamState, opts: &Options) -> Value {
    let params = &st.params;
    let names: Vec<String> = params.keys().cloned().collect();
    let all = param_set_json(params, opts, None);

    let defaults_available = !st.defaults.is_empty();
    let changed_map: BTreeMap<String, f64> = params
        .iter()
        .filter(|(n, v)| match st.defaults.get(*n) {
            Some(d) => d != *v,
            None => true,
        })
        .map(|(n, v)| (n.clone(), *v))
        .collect();
    let mut changed_obj = Map::new();
    changed_obj.insert("count".into(), json!(changed_map.len()));
    changed_obj.insert("available".into(), json!(defaults_available));
    changed_obj.insert("text".into(), json!(param_text(&changed_map)));
    changed_obj.insert(
        "values".into(),
        if opts.include_param_values {
            map_to_json(&changed_map)
        } else {
            Value::Null
        },
    );
    if !defaults_available {
        changed_obj.insert(
            "note".into(),
            json!(i18n::tr!(
                "be.lt_review.hardware_report.param_set_note_no_defaults"
            )),
        );
    }

    let base = match opts.minimal_base {
        BaseMode::Auto => {
            if defaults_available {
                "changed"
            } else {
                "all"
            }
        }
        BaseMode::Changed => "changed",
        BaseMode::All => "all",
    };
    let mut skip: HashSet<String> = SKIP_ALWAYS.iter().map(|s| (*s).to_string()).collect();
    let included: HashSet<&str> = opts.minimal_groups.iter().map(String::as_str).collect();
    for g in MINIMAL_GROUPS {
        if included.contains(g) {
            continue;
        }
        if let Some(specs) = minimal_specs(g) {
            for n in match_minimal_params(&specs, &names) {
                skip.insert(n);
            }
        }
    }
    let minimal_map: BTreeMap<String, f64> = params
        .iter()
        .filter(|(n, v)| {
            if base == "changed" && st.defaults.get(*n) == Some(*v) {
                return false;
            }
            !skip.contains(*n)
        })
        .map(|(n, v)| (n.clone(), *v))
        .collect();
    let mut minimal_obj = Map::new();
    minimal_obj.insert("count".into(), json!(minimal_map.len()));
    minimal_obj.insert("base".into(), json!(base));
    minimal_obj.insert("groups".into(), json!(opts.minimal_groups));
    minimal_obj.insert("text".into(), json!(param_text(&minimal_map)));
    minimal_obj.insert(
        "values".into(),
        if opts.include_param_values {
            map_to_json(&minimal_map)
        } else {
            Value::Null
        },
    );

    json!({
        "all": all,
        "changed": Value::Object(changed_obj),
        "minimal": Value::Object(minimal_obj),
    })
}

// ---------------------------------------------------------------------------
// 主装配
// ---------------------------------------------------------------------------

fn json_vec3_from_value(v: &Value, key: &str) -> Option<[f64; 3]> {
    let a = v.get(key)?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

#[allow(clippy::too_many_arguments)]
fn assemble(
    log: Option<&LogFile>,
    st: ParamState,
    opts: &Options,
    ctl: &mut Ctl<'_>,
    kind: &str,
    extra_warnings: Vec<String>,
    param_text_chars: Option<usize>,
) -> Result<Value, ToolError> {
    let params = &st.params;
    let mut warnings = extra_warnings;

    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_identify_firmware"),
        20.0,
    );
    let ver = log.map(get_version_and_board).unwrap_or_default();
    let board_name = ver.board_id.and_then(board_name_for);
    let meta = vehicle_meta();
    let vehicle = build_vehicle(ver.build_type, params);
    let vehicle_key = vehicle.as_ref().map(|v| v.key);
    let frame = vehicle
        .as_ref()
        .map(|v| build_frame(&meta, v, params))
        .unwrap_or_default();

    let (ins, mut offsets) = build_ins(params, log);
    let compasses = build_compasses(params, log);
    let barometers = build_barometers(params, log);
    let airspeed = build_airspeed(params, log);
    let gps = build_gps(params, log);
    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_parse_sensors"),
        40.0,
    );
    ctl.checkpoint()?;

    for (i, g) in gps.iter().enumerate() {
        let Some(pos) = json_vec3_from_value(g, "pos") else {
            continue;
        };
        if let Some(mb) = json_vec3_from_value(g, "moving_base") {
            offsets.push(OffsetEntry {
                name: format!("GPS {} Master", i + 1),
                kind: "gps",
                index: (i + 1) as u32,
                x: pos[0],
                y: pos[1],
                z: pos[2],
            });
            offsets.push(OffsetEntry {
                name: format!("GPS {} Slave", i + 1),
                kind: "gps",
                index: (i + 1) as u32,
                x: pos[0] - mb[0],
                y: pos[1] - mb[1],
                z: pos[2] - mb[2],
            });
        } else {
            offsets.push(OffsetEntry {
                name: format!("GPS {}", i + 1),
                kind: "gps",
                index: (i + 1) as u32,
                x: pos[0],
                y: pos[1],
                z: pos[2],
            });
        }
    }
    let (rangefinders, rng_offs) = build_rangefinder(params);
    offsets.extend(rng_offs);
    let (flow, flow_offs) = build_flow(params);
    offsets.extend(flow_offs);
    let (viso, viso_offs) = build_viso(params);
    offsets.extend(viso_offs);

    let can_devices = log.map(build_can).unwrap_or_default();
    let outputs = build_outputs(&meta, vehicle_key, params);
    let iomcu = log.and_then(build_iomcu);
    let watchdog = log.map(has_watchdog).unwrap_or(false);
    let crash_dump = log.map(has_crash_dump).unwrap_or(false);
    let arming = getp(params, "ARMING_SKIPCHK")
        .map(|v| v != 0.0)
        .unwrap_or(false)
        || getp(params, "ARMING_CHECK") == Some(0.0);

    let max_offset = offsets.iter().fold(0.0f64, |a, e| {
        a.max(e.x.abs()).max(e.y.abs()).max(e.z.abs())
    });
    let sensor_offsets = json!({
        "origin": {"name": "CG", "x": 0.0, "y": 0.0, "z": 0.0},
        "sensors": offsets.iter().map(OffsetEntry::to_json).collect::<Vec<_>>(),
        "max_offset": finite_or_null(max_offset),
        "has_plot": max_offset > 0.0
    });

    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_build_param_sets"),
        60.0,
    );
    ctl.checkpoint()?;
    let param_sets = build_param_sets(&st, opts);
    let mut param_changes_json: Vec<Value> = Vec::new();
    for (name, changes) in &st.changes {
        if name.starts_with("STAT_") {
            continue;
        }
        param_changes_json.push(json!({
            "name": name,
            "changes": changes.iter().map(|c| json!({"time_s": finite_or_null(c.time_s), "value": finite_or_null(c.value)})).collect::<Vec<_>>()
        }));
    }

    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_extract_waypoints"),
        72.0,
    );
    let waypoints = match log {
        Some(l) => extract_waypoints(l, ctl, &mut warnings)?,
        None => None,
    };
    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_extract_files"),
        82.0,
    );
    let files = match log {
        Some(l) => extract_files(l, opts, ctl, &mut warnings)?,
        None => None,
    };
    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_log_stats"),
        90.0,
    );
    let log_stats = match log {
        Some(l) => Some(build_log_stats(l, ctl)?),
        None => None,
    };

    if st.skipped_nonfinite > 0 {
        warnings.push(i18n::tr!(
            "be.lt_review.hardware_report.warn_ignored_nonfinite_params",
            "count" => st.skipped_nonfinite
        ));
    }
    if let Some(l) = log {
        if st.params.is_empty() {
            warnings.push(i18n::tr!(
                "be.lt_review.hardware_report.warn_no_parm_records"
            ));
        }
        if ver.fw_string.is_none() && ver.flight_controller.is_none() {
            warnings.push(i18n::tr!(
                "be.lt_review.hardware_report.warn_no_firmware_banner"
            ));
        }
        if watchdog {
            warnings.push(i18n::tr!(
                "be.lt_review.hardware_report.warn_watchdog_records"
            ));
        }
        if crash_dump {
            warnings.push(i18n::tr!("be.lt_review.hardware_report.warn_crash_dump"));
        }
        let _ = l;
    } else {
        warnings.push(i18n::tr!(
            "be.lt_review.hardware_report.warn_param_text_input"
        ));
    }
    if arming {
        warnings.push("Arming checks disabled".into());
    }

    let firmware = json!({
        "fw_string": ver.fw_string,
        "fw_hash": ver.fw_hash,
        "os_string": ver.os_string,
        "flight_controller": ver.flight_controller,
        "board_id": ver.board_id,
        "board_name": board_name,
        "build_type": ver.build_type,
        "filter_version": ver.filter_version,
        "maj": ver.maj,
        "min": ver.min,
        "pat": ver.pat,
        "version_check": "offline"
    });

    let hardware = json!({
        "flight_controller": ver.flight_controller,
        "board_id": ver.board_id,
        "board_name": board_name,
        "build_type": ver.build_type,
        "vehicle": vehicle.as_ref().map(|v| v.label.clone()),
        "vehicle_key": vehicle_key,
        "param_count": params.len(),
        "frame": frame,
        "inertial_sensors": ins,
        "compasses": compasses,
        "barometers": barometers,
        "gps": gps,
        "airspeed_sensors": airspeed,
        "rangefinders": rangefinders,
        "flow": flow,
        "viso": viso,
        "can_devices": can_devices,
        "outputs": outputs,
        "iomcu": iomcu,
        "watchdog": watchdog,
        "crash_dump": crash_dump,
        "arming_checks_disabled": arming
    });

    let input = match param_text_chars {
        Some(n) => json!({"kind": kind, "param_text_chars": n}),
        None => json!({"kind": kind}),
    };

    ctl.report(&i18n::tr!("be.lt_review.stage.done"), 100.0);
    Ok(json!({
        "schema": SCHEMA,
        "tool": "hardware_report",
        "input": input,
        "hardware": hardware,
        "firmware": firmware,
        "parameter_sets": param_sets,
        "param_changes": param_changes_json,
        "sensor_offsets": sensor_offsets,
        "waypoints": waypoints,
        "files": files,
        "log_stats": log_stats,
        "warnings": warnings
    }))
}

/// 运行 HardwareReport（DataFlash .bin 日志）。
pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let opts = parse_options(params)?;
    if log.kind != logparse::FileKind::DataFlash {
        return Err(ToolError::NotDataFlash(log.kind.as_str().to_string()));
    }
    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_parse_params_firmware"),
        5.0,
    );
    let st = load_param_state(log, ctl)?;
    ctl.checkpoint()?;
    assemble(Some(log), st, &opts, ctl, "bin", Vec::new(), None)
}

/// 运行 HardwareReport（.param 文本输入；由前端读文件后经 params.param_text 或 server 传入）。
pub fn run_param_text(text: &str, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let opts = parse_options(params)?;
    ctl.report(
        &i18n::tr!("be.lt_review.hardware_report.stage_parse_param_text"),
        10.0,
    );
    let (map, warnings) = parse_param_text(text)?;
    let st = ParamState {
        params: map,
        ..ParamState::default()
    };
    assemble(
        None,
        st,
        &opts,
        ctl,
        "param",
        warnings,
        Some(text.chars().count()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_matches_reference_examples() {
        let mut v = vec![
            "MAV_GCS_SYSID",
            "MAV1_ADSB",
            "MAV2_ADSB",
            "BARO1_DEVID",
            "BARO_ALT_OFFSET",
            "INS_ACC1_CALTEMP",
            "INS_ACC2_CALTEMP",
            "INS_ACCEL_FILTER",
            "ARSPD2_TYPE",
            "ARSPD_AUTOCAL",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            vec![
                "ARSPD_AUTOCAL",
                "ARSPD2_TYPE",
                "BARO_ALT_OFFSET",
                "BARO1_DEVID",
                "INS_ACC1_CALTEMP",
                "INS_ACC2_CALTEMP",
                "INS_ACCEL_FILTER",
                "MAV_GCS_SYSID",
                "MAV1_ADSB",
                "MAV2_ADSB"
            ]
        );
    }

    #[test]
    fn param_format_is_f32_shortest() {
        assert_eq!(param_to_string(180.0), "180");
        assert_eq!(param_to_string(0.1), "0.1");
        assert_eq!(param_to_string(0.07622708), "0.07622708");
        assert_eq!(param_to_string(-0.0), "0");
    }

    #[test]
    fn param_text_parse_skips_comments_and_bad_lines() {
        let text = "# comment\n; another\n\nA,1\nB = 2.5\nC\t3\nBAD\nD,abc\nE,4 # tail\n";
        let (m, w) = i18n::with_locale(i18n::Locale::En, || parse_param_text(text)).unwrap();
        assert_eq!(m.get("A"), Some(&1.0));
        assert_eq!(m.get("B"), Some(&2.5));
        assert_eq!(m.get("C"), Some(&3.0));
        assert_eq!(m.get("E"), Some(&4.0));
        assert!(!m.contains_key("#"));
        assert!(!m.contains_key("D"));
        assert_eq!(m.len(), 4);
        assert!(w.iter().any(|x| x.contains("2 lines")));
    }

    #[test]
    fn empty_param_text_is_bad_params() {
        assert!(matches!(
            parse_param_text("# nothing\n"),
            Err(ToolError::BadParams(_))
        ));
    }

    #[test]
    fn iso_conversion() {
        assert_eq!(unix_ms_to_iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            unix_ms_to_iso(1_780_000_000_000),
            "2026-05-28T20:26:40.000Z"
        );
    }
}
