//! cargosat-core: a Sega Saturn emulator core.
//!
//! The entry point is [`Saturn`]: create it with a BIOS image, insert a disc,
//! then call [`Saturn::run_frame`] once per video frame and read the
//! framebuffer and audio samples.

pub mod bus;
pub mod cart;
pub mod cdblock;
pub mod disc;
pub mod m68k;
pub mod saturn;
pub mod scsp;
pub mod scu;
pub mod sh2;
pub mod smpc;
pub mod vdp1;
pub mod vdp2;

pub use cart::{ram_cart_for_product, BackupSize, CartKind};
pub use disc::DiscError;
pub use saturn::{region_for_areas, DiscInfo, Saturn};
pub use smpc::{button, Region, MAX_PLAYERS};
pub use vdp2::Deinterlace;
