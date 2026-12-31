//! 两条调度循环都在同一订阅线程运行。只让同一网络的在途请求共用连接池。
//! 账号、请求、鉴权头都不放进共享状态。最后一个使用者结束后释放客户端。
use super::{build_client, Client, Failure};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};

#[derive(Default)]
struct Active {
    network: Option<[u8; 32]>,
    client: Weak<Client>,
}

thread_local! {
    static ACTIVE: RefCell<Active> = RefCell::default();
}

pub(super) fn acquire(proxy: Option<&str>) -> Result<Arc<Client>, Failure> {
    // 不缓存原始代理地址。显式代理和默认网络严格分开，切换时不影响仍在运行的查询。
    let network = proxy.map(|url| Sha256::digest(url.as_bytes()).into());
    ACTIVE.with(|cell| {
        let mut active = cell.borrow_mut();
        if active.network == network {
            if let Some(client) = active.client.upgrade() {
                return Ok(client);
            }
        }
        let client = Arc::new(build_client(proxy)?);
        *active = Active {
            network,
            client: Arc::downgrade(&client),
        };
        Ok(client)
    })
}
