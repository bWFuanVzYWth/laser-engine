// 以验证入口为 crate 根装配真实存储模块和所需别名。
#[path = "../src/error.rs"]
mod error;
#[path = "../../svdag_view/src/layout.rs"]
mod layout;
#[path = "../../svdag_view/src/morton.rs"]
mod morton;
#[path = "../../svdag_view/src/node.rs"]
mod node;
#[path = "../src/pool.rs"]
mod pool;
#[path = "proofs/state.rs"]
mod state;
#[path = "../../svdag_view/src/wide.rs"]
mod wide;
mod hashdag {
    pub use crate::{
        error::Error,
        layout::{DAG_DEPTH, NODE_FANOUT, ROOT_LOD},
    };
}
pub use error::Error;
pub use morton::ZOrder20x3;
pub use node::{Child, NodeIdx};
