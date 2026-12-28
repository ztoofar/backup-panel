import { useState } from 'react';
import { App, Button, Card, Form, Input, Space, Typography } from 'antd';
import { CloudServerOutlined, LockOutlined, UserOutlined, BulbOutlined } from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { ThemeMode } from '../types';

interface Props {
  theme: ThemeMode;
  onCycleTheme: () => void;
  onSuccess: () => void;
}

export default function LoginPage({ theme, onCycleTheme, onSuccess }: Props) {
  const { message } = App.useApp();
  const [loading, setLoading] = useState(false);

  const handleFinish = async (values: { username: string; password: string }) => {
    setLoading(true);
    try {
      await apiRequest('/api/auth/login', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success('登录成功');
      onSuccess();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '登录失败');
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="panel-shell login-shell">
      <Card
        className="scifi-card login-card"
        extra={
          <Button
            type="text"
            size="small"
            icon={<BulbOutlined />}
            onClick={onCycleTheme}
            title={`当前主题: ${theme}`}
          >
            {theme === 'light' ? '亮色' : theme === 'dark' ? '深色' : '极黑'}
          </Button>
        }
        title={
          <Space>
            <span className="sider-logo-icon">
              <CloudServerOutlined />
            </span>
            <span>Backup Panel</span>
          </Space>
        }
      >
        <Typography.Paragraph type="secondary" style={{ marginBottom: 20 }}>
          服务器自动化备份与百度网盘管理面板
        </Typography.Paragraph>
        <Form layout="vertical" initialValues={{ username: 'admin' }} onFinish={handleFinish}>
          <Form.Item name="username" label="管理员账号" rules={[{ required: true, message: '请输入账号' }]}>
            <Input prefix={<UserOutlined />} placeholder="admin" size="large" />
          </Form.Item>
          <Form.Item name="password" label="密码" rules={[{ required: true, message: '请输入密码' }]}>
            <Input.Password prefix={<LockOutlined />} placeholder="请输入密码" size="large" />
          </Form.Item>
          <Button type="primary" htmlType="submit" loading={loading} block size="large">
            登 录
          </Button>
        </Form>
      </Card>
    </div>
  );
}
