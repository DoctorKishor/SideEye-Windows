pub mod engine;
pub mod filter;
pub mod shield_state;
pub mod types;

pub use engine::ShieldEngine;
pub use shield_state::{badge_visibility, smoothstep, smootherstep, FrontMaskGeometry, ShieldState};
pub use types::{
    DesktopRect, FaceSample, HeadPose, MonitorSpan, ShieldConfig, ShieldOutput, ShieldReason,
    SweepDirection,
};
