CREATE TRIGGER subscriptions_changed AFTER UPDATE ON accounts
WHEN NEW.plan<>OLD.plan OR NEW.state<>OLD.state OR NEW.expires_at<>OLD.expires_at
     OR NEW.session<>OLD.session
BEGIN
    UPDATE subscriptions SET
      revision=revision+1,
      (tier,authorized_until)=(SELECT tier,authorized_until FROM subscription_source WHERE account_id=NEW.id),
      failure=CASE WHEN failure='authorization' AND NEW.session<>OLD.session THEN 'unconfirmed' ELSE failure END
      -- 订阅查询已在同一事务写入新分组。仅套餐名变化且分组已一致时，避免二次改写。
      WHERE account_id=NEW.id AND (
        NEW.session<>OLD.session OR NEW.state<>OLD.state OR NEW.expires_at<>OLD.expires_at
        OR NEW.plan_source<>'subscription'
        OR tier<>(SELECT tier FROM subscription_source WHERE account_id=NEW.id)
      );
END;
