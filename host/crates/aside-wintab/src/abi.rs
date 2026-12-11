//! Wintab 1.4 ABI definitions (constants and C-layout structures).
//! Reference: Wacom Wintab 1.4 specification (`WINTAB.H`, `PKTDEF.H`).

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use windows::core::BOOL;

pub type HCTX = usize;
pub type HMGR = usize;
pub type WTPKT = u32;
pub type FIX32 = u32;

pub const LCNAMELEN: usize = 40;
pub const TABLET_EXT: i32 = 65535;
pub const MAX_PRESSURE: i32 = aside_proto::wintab::MAX_PRESSURE as i32;
pub const PKT_RATE: u32 = 240;

// Default message base and offsets
pub const WT_DEFBASE: u32 = 0x7FF0;
pub const WT_PACKET_OFF: u32 = 0;
pub const WT_CTXOPEN_OFF: u32 = 1;
pub const WT_CTXCLOSE_OFF: u32 = 2;
pub const WT_CTXUPDATE_OFF: u32 = 3;
pub const WT_CTXOVERLAP_OFF: u32 = 4;
pub const WT_PROXIMITY_OFF: u32 = 5;
pub const WT_INFOCHANGE_OFF: u32 = 6;
pub const WT_CSRCHANGE_OFF: u32 = 7;

// Packet data bitmask (PK_*)
pub const PK_CONTEXT: WTPKT = 0x0001;
pub const PK_STATUS: WTPKT = 0x0002;
pub const PK_TIME: WTPKT = 0x0004;
pub const PK_CHANGED: WTPKT = 0x0008;
pub const PK_SERIAL_NUMBER: WTPKT = 0x0010;
pub const PK_CURSOR: WTPKT = 0x0020;
pub const PK_BUTTONS: WTPKT = 0x0040;
pub const PK_X: WTPKT = 0x0080;
pub const PK_Y: WTPKT = 0x0100;
pub const PK_Z: WTPKT = 0x0200;
pub const PK_NORMAL_PRESSURE: WTPKT = 0x0400;
pub const PK_TANGENT_PRESSURE: WTPKT = 0x0800;
pub const PK_ORIENTATION: WTPKT = 0x1000;
pub const PK_ROTATION: WTPKT = 0x2000;

pub const SUPPORTED_PKTDATA: WTPKT = PK_CONTEXT
    | PK_STATUS
    | PK_TIME
    | PK_CHANGED
    | PK_SERIAL_NUMBER
    | PK_CURSOR
    | PK_BUTTONS
    | PK_X
    | PK_Y
    | PK_NORMAL_PRESSURE
    | PK_ORIENTATION;

// Context options (CXO_*)
pub const CXO_SYSTEM: u32 = 0x0001;
pub const CXO_PEN: u32 = 0x0002;
pub const CXO_MESSAGES: u32 = 0x0004;
pub const CXO_MARGIN: u32 = 0x8000;
pub const CXO_MGNINSIDE: u32 = 0x4000;
pub const CXO_CSRMESSAGES: u32 = 0x0008;

// Context status (CXS_*)
pub const CXS_DISABLED: u32 = 0x0001;
pub const CXS_OBSCURED: u32 = 0x0002;
pub const CXS_ONTOP: u32 = 0x0004;

// Packet status (TPS_*)
pub const TPS_PROXIMITY: u32 = 0x0001;
pub const TPS_QUEUE_ERR: u32 = 0x0002;
pub const TPS_MARGIN: u32 = 0x0004;
pub const TPS_GRAB: u32 = 0x0008;
pub const TPS_INVERT: u32 = 0x0010;

// Relative button change codes (TBN_*)
pub const TBN_NONE: u32 = 0;
pub const TBN_UP: u32 = 1;
pub const TBN_DOWN: u32 = 2;

// Hardware capabilities (HWC_*)
pub const HWC_INTEGRATED: u32 = 0x0001;
pub const HWC_TOUCH: u32 = 0x0002;
pub const HWC_HARDPROX: u32 = 0x0004;
pub const HWC_PHYSID_CURSORS: u32 = 0x0008;

// Units (TU_*)
pub const TU_NONE: u32 = 0;
pub const TU_INCHES: u32 = 1;
pub const TU_CENTIMETERS: u32 = 2;
pub const TU_CIRCLE: u32 = 3;

// System button codes (SBN_*)
pub const SBN_NONE: u8 = 0x00;
pub const SBN_LCLICK: u8 = 0x01;
pub const SBN_RCLICK: u8 = 0x04;
pub const SBN_MCLICK: u8 = 0x07;

// WTInfo categories (WTI_*)
pub const WTI_INTERFACE: u32 = 1;
pub const WTI_STATUS: u32 = 2;
pub const WTI_DEFCONTEXT: u32 = 3;
pub const WTI_DEFSYSCTX: u32 = 4;
pub const WTI_DEVICES: u32 = 100;
pub const WTI_CURSORS: u32 = 200;
pub const WTI_EXTENSIONS: u32 = 300;
pub const WTI_DDCTXS: u32 = 400;
pub const WTI_DSCTXS: u32 = 500;

// WTI_INTERFACE indices
pub const IFC_WINTABID: u32 = 1;
pub const IFC_SPECVERSION: u32 = 2;
pub const IFC_IMPLVERSION: u32 = 3;
pub const IFC_NDEVICES: u32 = 4;
pub const IFC_NCURSORS: u32 = 5;
pub const IFC_NCONTEXTS: u32 = 6;
pub const IFC_CTXOPTIONS: u32 = 7;
pub const IFC_CTXSAVESIZE: u32 = 8;
pub const IFC_NEXTENSIONS: u32 = 9;
pub const IFC_NMANAGERS: u32 = 10;

// WTI_STATUS indices
pub const STA_CONTEXTS: u32 = 1;
pub const STA_SYSCTXS: u32 = 2;
pub const STA_PKTRATE: u32 = 3;
pub const STA_PKTDATA: u32 = 4;
pub const STA_MANAGERS: u32 = 5;
pub const STA_SYSTEM: u32 = 6;
pub const STA_BUTTONUSE: u32 = 7;
pub const STA_SYSBTNUSE: u32 = 8;

// WTI_DEFCONTEXT / WTI_DEFSYSCTX indices
pub const CTX_NAME: u32 = 1;
pub const CTX_OPTIONS: u32 = 2;
pub const CTX_STATUS: u32 = 3;
pub const CTX_LOCKS: u32 = 4;
pub const CTX_MSGBASE: u32 = 5;
pub const CTX_DEVICE: u32 = 6;
pub const CTX_PKTRATE: u32 = 7;
pub const CTX_PKTDATA: u32 = 8;
pub const CTX_PKTMODE: u32 = 9;
pub const CTX_MOVEMASK: u32 = 10;
pub const CTX_BTNDNMASK: u32 = 11;
pub const CTX_BTNUPMASK: u32 = 12;
pub const CTX_INORGX: u32 = 13;
pub const CTX_INORGY: u32 = 14;
pub const CTX_INORGZ: u32 = 15;
pub const CTX_INEXTX: u32 = 16;
pub const CTX_INEXTY: u32 = 17;
pub const CTX_INEXTZ: u32 = 18;
pub const CTX_OUTORGX: u32 = 19;
pub const CTX_OUTORGY: u32 = 20;
pub const CTX_OUTORGZ: u32 = 21;
pub const CTX_OUTEXTX: u32 = 22;
pub const CTX_OUTEXTY: u32 = 23;
pub const CTX_OUTEXTZ: u32 = 24;
pub const CTX_SENSX: u32 = 25;
pub const CTX_SENSY: u32 = 26;
pub const CTX_SENSZ: u32 = 27;
pub const CTX_SYSMODE: u32 = 28;
pub const CTX_SYSORGX: u32 = 29;
pub const CTX_SYSORGY: u32 = 30;
pub const CTX_SYSEXTX: u32 = 31;
pub const CTX_SYSEXTY: u32 = 32;
pub const CTX_SYSSENSX: u32 = 33;
pub const CTX_SYSSENSY: u32 = 34;

// WTI_DEVICES indices
pub const DVC_NAME: u32 = 1;
pub const DVC_HARDWARE: u32 = 2;
pub const DVC_NCSRTYPES: u32 = 3;
pub const DVC_FIRSTCSR: u32 = 4;
pub const DVC_PKTRATE: u32 = 5;
pub const DVC_PKTDATA: u32 = 6;
pub const DVC_PKTMODE: u32 = 7;
pub const DVC_CSRDATA: u32 = 8;
pub const DVC_XMARGIN: u32 = 9;
pub const DVC_YMARGIN: u32 = 10;
pub const DVC_ZMARGIN: u32 = 11;
pub const DVC_X: u32 = 12;
pub const DVC_Y: u32 = 13;
pub const DVC_Z: u32 = 14;
pub const DVC_NPRESSURE: u32 = 15;
pub const DVC_TPRESSURE: u32 = 16;
pub const DVC_ORIENTATION: u32 = 17;
pub const DVC_ROTATION: u32 = 18;
pub const DVC_PNPID: u32 = 19;

// WTI_CURSORS indices
pub const CSR_NAME: u32 = 1;
pub const CSR_ACTIVE: u32 = 2;
pub const CSR_PKTDATA: u32 = 3;
pub const CSR_BUTTONS: u32 = 4;
pub const CSR_BUTTONBITS: u32 = 5;
pub const CSR_BTNNAMES: u32 = 6;
pub const CSR_BUTTONMAP: u32 = 7;
pub const CSR_SYSBTNMAP: u32 = 8;
pub const CSR_NPBUTTON: u32 = 9;
pub const CSR_NPBTNMARKS: u32 = 10;
pub const CSR_NPRESPONSE: u32 = 11;
pub const CSR_TPBUTTON: u32 = 12;
pub const CSR_TPBTNMARKS: u32 = 13;
pub const CSR_TPRESPONSE: u32 = 14;
pub const CSR_PHYSID: u32 = 15;
pub const CSR_MODE: u32 = 16;
pub const CSR_MINPKTDATA: u32 = 17;
pub const CSR_MINBUTTONS: u32 = 18;
pub const CSR_CAPABILITIES: u32 = 19;
pub const CSR_TYPE: u32 = 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AXIS {
    pub axMin: i32,
    pub axMax: i32,
    pub axUnits: u32,
    pub axResolution: FIX32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ORIENTATION {
    pub orAzimuth: i32,
    pub orAltitude: i32,
    pub orTwist: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ROTATION {
    pub roPitch: i32,
    pub roRoll: i32,
    pub roYaw: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LOGCONTEXTA {
    pub lcName: [u8; LCNAMELEN],
    pub lcOptions: u32,
    pub lcStatus: u32,
    pub lcLocks: u32,
    pub lcMsgBase: u32,
    pub lcDevice: u32,
    pub lcPktRate: u32,
    pub lcPktData: WTPKT,
    pub lcPktMode: WTPKT,
    pub lcMoveMask: WTPKT,
    pub lcBtnDnMask: u32,
    pub lcBtnUpMask: u32,
    pub lcInOrgX: i32,
    pub lcInOrgY: i32,
    pub lcInOrgZ: i32,
    pub lcInExtX: i32,
    pub lcInExtY: i32,
    pub lcInExtZ: i32,
    pub lcOutOrgX: i32,
    pub lcOutOrgY: i32,
    pub lcOutOrgZ: i32,
    pub lcOutExtX: i32,
    pub lcOutExtY: i32,
    pub lcOutExtZ: i32,
    pub lcSensX: FIX32,
    pub lcSensY: FIX32,
    pub lcSensZ: FIX32,
    pub lcSysMode: BOOL,
    pub lcSysOrgX: i32,
    pub lcSysOrgY: i32,
    pub lcSysExtX: i32,
    pub lcSysExtY: i32,
    pub lcSysSensX: FIX32,
    pub lcSysSensY: FIX32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LOGCONTEXTW {
    pub lcName: [u16; LCNAMELEN],
    pub lcOptions: u32,
    pub lcStatus: u32,
    pub lcLocks: u32,
    pub lcMsgBase: u32,
    pub lcDevice: u32,
    pub lcPktRate: u32,
    pub lcPktData: WTPKT,
    pub lcPktMode: WTPKT,
    pub lcMoveMask: WTPKT,
    pub lcBtnDnMask: u32,
    pub lcBtnUpMask: u32,
    pub lcInOrgX: i32,
    pub lcInOrgY: i32,
    pub lcInOrgZ: i32,
    pub lcInExtX: i32,
    pub lcInExtY: i32,
    pub lcInExtZ: i32,
    pub lcOutOrgX: i32,
    pub lcOutOrgY: i32,
    pub lcOutOrgZ: i32,
    pub lcOutExtX: i32,
    pub lcOutExtY: i32,
    pub lcOutExtZ: i32,
    pub lcSensX: FIX32,
    pub lcSensY: FIX32,
    pub lcSensZ: FIX32,
    pub lcSysMode: BOOL,
    pub lcSysOrgX: i32,
    pub lcSysOrgY: i32,
    pub lcSysExtX: i32,
    pub lcSysExtY: i32,
    pub lcSysSensX: FIX32,
    pub lcSysSensY: FIX32,
}

impl LOGCONTEXTW {
    pub fn to_ansi(&self) -> LOGCONTEXTA {
        let mut name = [0u8; LCNAMELEN];
        for (i, &c) in self.lcName.iter().enumerate() {
            if c == 0 {
                break;
            }
            name[i] = if c < 0x80 { c as u8 } else { b'?' };
        }
        LOGCONTEXTA {
            lcName: name,
            lcOptions: self.lcOptions,
            lcStatus: self.lcStatus,
            lcLocks: self.lcLocks,
            lcMsgBase: self.lcMsgBase,
            lcDevice: self.lcDevice,
            lcPktRate: self.lcPktRate,
            lcPktData: self.lcPktData,
            lcPktMode: self.lcPktMode,
            lcMoveMask: self.lcMoveMask,
            lcBtnDnMask: self.lcBtnDnMask,
            lcBtnUpMask: self.lcBtnUpMask,
            lcInOrgX: self.lcInOrgX,
            lcInOrgY: self.lcInOrgY,
            lcInOrgZ: self.lcInOrgZ,
            lcInExtX: self.lcInExtX,
            lcInExtY: self.lcInExtY,
            lcInExtZ: self.lcInExtZ,
            lcOutOrgX: self.lcOutOrgX,
            lcOutOrgY: self.lcOutOrgY,
            lcOutOrgZ: self.lcOutOrgZ,
            lcOutExtX: self.lcOutExtX,
            lcOutExtY: self.lcOutExtY,
            lcOutExtZ: self.lcOutExtZ,
            lcSensX: self.lcSensX,
            lcSensY: self.lcSensY,
            lcSensZ: self.lcSensZ,
            lcSysMode: self.lcSysMode,
            lcSysOrgX: self.lcSysOrgX,
            lcSysOrgY: self.lcSysOrgY,
            lcSysExtX: self.lcSysExtX,
            lcSysExtY: self.lcSysExtY,
            lcSysSensX: self.lcSysSensX,
            lcSysSensY: self.lcSysSensY,
        }
    }

    pub fn from_ansi(a: &LOGCONTEXTA) -> Self {
        let mut name = [0u16; LCNAMELEN];
        for (i, &c) in a.lcName.iter().enumerate() {
            name[i] = c as u16;
            if c == 0 {
                break;
            }
        }
        Self {
            lcName: name,
            lcOptions: a.lcOptions,
            lcStatus: a.lcStatus,
            lcLocks: a.lcLocks,
            lcMsgBase: a.lcMsgBase,
            lcDevice: a.lcDevice,
            lcPktRate: a.lcPktRate,
            lcPktData: a.lcPktData,
            lcPktMode: a.lcPktMode,
            lcMoveMask: a.lcMoveMask,
            lcBtnDnMask: a.lcBtnDnMask,
            lcBtnUpMask: a.lcBtnUpMask,
            lcInOrgX: a.lcInOrgX,
            lcInOrgY: a.lcInOrgY,
            lcInOrgZ: a.lcInOrgZ,
            lcInExtX: a.lcInExtX,
            lcInExtY: a.lcInExtY,
            lcInExtZ: a.lcInExtZ,
            lcOutOrgX: a.lcOutOrgX,
            lcOutOrgY: a.lcOutOrgY,
            lcOutOrgZ: a.lcOutOrgZ,
            lcOutExtX: a.lcOutExtX,
            lcOutExtY: a.lcOutExtY,
            lcOutExtZ: a.lcOutExtZ,
            lcSensX: a.lcSensX,
            lcSensY: a.lcSensY,
            lcSensZ: a.lcSensZ,
            lcSysMode: a.lcSysMode,
            lcSysOrgX: a.lcSysOrgX,
            lcSysOrgY: a.lcSysOrgY,
            lcSysExtX: a.lcSysExtX,
            lcSysExtY: a.lcSysExtY,
            lcSysSensX: a.lcSysSensX,
            lcSysSensY: a.lcSysSensY,
        }
    }
}

pub fn make_fix32(int_part: u16, frac_part: u16) -> FIX32 {
    ((int_part as u32) << 16) | frac_part as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn struct_sizes_match_wintab_1_4() {
        assert_eq!(size_of::<AXIS>(), 16);
        assert_eq!(size_of::<ORIENTATION>(), 12);
        assert_eq!(size_of::<ROTATION>(), 12);
        assert_eq!(size_of::<LOGCONTEXTA>(), 172);
        assert_eq!(size_of::<LOGCONTEXTW>(), 212);
    }
}
