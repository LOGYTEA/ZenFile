#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMethod {
    Password,
    Sms,
    BrowserCookie,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub auth_methods: &'static [AuthMethod],
    pub risk_note: Option<&'static str>,
    pub login_url: &'static str,
}

pub static PROVIDERS: &[ProviderDescriptor] = &[
    ProviderDescriptor {
        id: "pan123",
        display_name: "123 云盘",
        auth_methods: &[AuthMethod::Password, AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://user.123pan.cn/centerlogin",
    },
    ProviderDescriptor {
        id: "lanzou",
        display_name: "蓝奏云",
        auth_methods: &[AuthMethod::Password, AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://pc.woozooo.com/account.php?action=login",
    },
    ProviderDescriptor {
        id: "lanzou-plus",
        display_name: "蓝奏云优享版",
        auth_methods: &[AuthMethod::Password, AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://www.ilanzou.com/",
    },
    ProviderDescriptor {
        id: "xunlei",
        display_name: "迅雷网盘",
        auth_methods: &[
            AuthMethod::Password,
            AuthMethod::Sms,
            AuthMethod::BrowserCookie,
        ],
        risk_note: None,
        login_url: "https://pan.xunlei.com/login/",
    },
    ProviderDescriptor {
        id: "guangya",
        display_name: "光鸭云盘",
        auth_methods: &[
            AuthMethod::Password,
            AuthMethod::Sms,
            AuthMethod::BrowserCookie,
        ],
        risk_note: None,
        login_url: "https://www.guangyapan.com/",
    },
    ProviderDescriptor {
        id: "quark",
        display_name: "夸克网盘",
        auth_methods: &[AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://pan.quark.cn/",
    },
    ProviderDescriptor {
        id: "uc",
        display_name: "UC 网盘",
        auth_methods: &[AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://drive.uc.cn/",
    },
    ProviderDescriptor {
        id: "baidu",
        display_name: "百度网盘",
        auth_methods: &[AuthMethod::BrowserCookie],
        risk_note: Some("百度网盘可能触发验证码或风控；请使用浏览器登录并遵守服务限速。"),
        login_url: "https://pan.baidu.com/",
    },
    ProviderDescriptor {
        id: "139",
        display_name: "139 和彩云",
        auth_methods: &[AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://yun.139.com/w/#/",
    },
    ProviderDescriptor {
        id: "115",
        display_name: "115 网盘",
        auth_methods: &[AuthMethod::BrowserCookie],
        risk_note: None,
        login_url: "https://115.com/",
    },
];

pub mod creds;
pub mod download;
pub mod http;
pub mod listing;
#[cfg(debug_assertions)]
pub mod mock;
pub mod path;
pub mod provider;
pub mod ui;

// The shell module is crate-private; these exports are consumed by cloud integration tasks.
#[cfg(debug_assertions)]
#[allow(unused_imports)]
pub use mock::MockProvider;
#[allow(unused_imports)]
pub use provider::{
    AuthInput, CloudError, CloudManager, DownloadTarget, Provider, RemoteDir, RemoteEntry, Session,
};
#[allow(unused_imports)]
pub use ui::{
    auth_method_label, browser_login_url, start_login, CloudAccountState, CloudDialog,
    CloudLoginJob, CloudUiState,
};

#[test]
fn registry_has_ten_unique_providers_in_approved_order() {
    let ids: Vec<_> = PROVIDERS.iter().map(|p| p.id).collect();
    assert_eq!(
        ids,
        [
            "pan123",
            "lanzou",
            "lanzou-plus",
            "xunlei",
            "guangya",
            "quark",
            "uc",
            "baidu",
            "139",
            "115"
        ]
    );
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 10);
    assert_eq!(PROVIDERS[0].auth_methods[0], AuthMethod::Password);
    assert_eq!(PROVIDERS[5].auth_methods, &[AuthMethod::BrowserCookie]);
    assert!(PROVIDERS[7].risk_note.is_some());
}
