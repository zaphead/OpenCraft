//! Core voxel primitives shared by the client and the server.
//!
//! Everything in this crate is deterministic and free of rendering or I/O
//! concerns so that client prediction and the authoritative server run the
//! exact same code.

pub mod block;
pub mod cannon;
pub mod codec;
pub mod coords;
pub mod entity;
pub mod felling;
pub mod inventory;
pub mod item;
pub mod lift;
pub mod light;
pub mod lore;
pub mod material;
pub mod mill;
pub mod physics;
pub mod place;
pub mod power;
pub mod raycast;
pub mod ride;
pub mod rubble;
pub mod recipe;
pub mod season;
pub mod skiff;
pub mod storage;
pub mod view;
pub mod water;
pub mod wheel;
pub mod wire;
pub mod world;

pub use block::{BlockId, Burn, RenderLayer, ToolKind, blocks};
pub use inventory::{InvAction, Inventory, ItemStack, Slot, SlotRef, Window};
pub use item::ItemId;
pub use physics::GameMode;
pub use ride::{RideKind, Seat};
pub use coords::*;
pub use storage::{BlockStorage, Light, LightStorage, light_rgb, light_sky, pack_light};
pub use view::ViewDistance;
pub use world::Terrain;
