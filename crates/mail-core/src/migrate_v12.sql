-- 旧任务只有每个地址的数量，无法根据时间推断某封邮件属于哪次收件。
ALTER TABLE mail_job ADD COLUMN receipt_scope_version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mail_message ADD COLUMN receive_job_id TEXT REFERENCES mail_job(id) ON DELETE SET NULL;
-- read_at 放在排序键之后，统计未读时只扫描本批索引。
CREATE INDEX receipt_messages ON mail_message(receive_job_id,display_alias_id,received_at DESC,id DESC,read_at)
 WHERE receive_job_id IS NOT NULL AND merged_into IS NULL;
