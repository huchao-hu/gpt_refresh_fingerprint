-- 只存摘要的 QQ 邮件没有 MIME 原件可供详情读取，单独保留含时区的发件日期。
-- 历史记录保持 NULL，不根据收件时间推算发件日期。
ALTER TABLE mail_message ADD COLUMN summary_date TEXT;
PRAGMA user_version=4;
