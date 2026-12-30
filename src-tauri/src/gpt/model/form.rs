//! 新增、编辑的字段规则。表单无法直接改写账号状态或确认过的套餐。
use super::{protect, random, Account, Database, Summary, R};
use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gpt) struct Form {
    pub id: Option<String>,
    pub email: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub mfa: String,
    // 省略表示不编辑，空字符串表示明确清空。
    pub method: Option<String>,
    pub sms: Option<String>,
    pub payment: Option<String>,
    pub note: Option<String>,
}

impl Form {
    pub(super) fn checked_email(&self) -> R<String> {
        let email = email_key(&self.email)?;
        if self.note.as_ref().is_some_and(|s| s.chars().count() > 2000)
            || [&self.payment, &self.method, &self.sms]
                .into_iter()
                .flatten()
                .any(|s| s.len() > 100)
        {
            return Err("账号资料过长".into());
        }
        Ok(email)
    }

    pub(super) fn apply_details(self, info: &mut Summary) -> bool {
        let note = self.note.map(|v| v.trim().to_owned());
        let mut changed = false;
        for (field, value) in [
            (&mut info.note, note),
            (&mut info.method, self.method),
            (&mut info.sms, self.sms),
            (&mut info.payment, self.payment),
        ] {
            if let Some(value) = value {
                if *field != value {
                    *field = value;
                    changed = true;
                }
            }
        }
        changed
    }
}

pub(super) fn email_key(s: &str) -> R<String> {
    let key = s.trim().to_lowercase();
    let (name, domain) = key.split_once('@').ok_or("请填写有效邮箱")?;
    if key.len() > 254
        || name.is_empty()
        || name.len() > 64
        || domain.contains('@')
        || !domain.contains('.')
        || domain.split('.').any(str::is_empty)
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || key.contains(['*', '…', '•', '<', '>'])
        || key.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("请填写完整有效的账号邮箱".into());
    }
    Ok(key)
}

impl Database {
    pub fn save(&mut self, mut form: Form) -> R<Value> {
        let password = Zeroizing::new(std::mem::take(&mut form.password));
        let mfa = Zeroizing::new(std::mem::take(&mut form.mfa));
        let email = form.checked_email()?;
        if password.len() > 4096 || mfa.len() > 2048 {
            return Err("账号资料过长".into());
        }
        let target = if let Some(id) = form.id.as_deref() {
            let a = self.get(id)?;
            a.info.status.ensure_editable()?;
            if a.info.email != email {
                return Err("编辑账号时不能修改邮箱".into());
            }
            if !password.is_empty() || !mfa.trim().is_empty() {
                a.bump_revision()?;
            }
            a
        } else {
            if self.accounts.iter().any(|a| a.info.email == email) {
                return Err("该邮箱已添加，请查看已有账号".into());
            }
            let info = Summary {
                id: random()?,
                email,
                ..Default::default()
            };
            self.accounts.push(Account {
                info,
                ..Default::default()
            });
            self.accounts.last_mut().ok_or("无法创建账号")?
        };
        let x = &mut target.info;
        if !password.is_empty() {
            target.password = protect(&x.id, "password", password.as_bytes())?;
        }
        if !mfa.trim().is_empty() {
            target.mfa = protect(&x.id, "mfa", mfa.trim().as_bytes())?;
        }
        form.apply_details(x);
        Ok(target.view())
    }
}
