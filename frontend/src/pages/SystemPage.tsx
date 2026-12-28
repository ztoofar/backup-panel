import { useEffect, useState } from 'react';
import { Alert, Button, Card, Col, Form, Input, Modal, Row, Space, message } from 'antd';
import { CloudDownloadOutlined, LockOutlined, SaveOutlined, SyncOutlined } from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { DashboardData, UpdateCheckResult } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
  onLogout: () => void;
}

export default function SystemPage({ data, onRefresh, onLogout }: Props) {
  const [updForm] = Form.useForm();
  const [pwdForm] = Form.useForm();
  const [savingUpd, setSavingUpd] = useState(false);
  const [checking, setChecking] = useState(false);
  const [applying, setApplying] = useState(false);
  const [checkResult, setCheckResult] = useState<UpdateCheckResult | null>(null);
  const [savingPwd, setSavingPwd] = useState(false);

  useEffect(() => {
    updForm.setFieldsValue(data.update);
  }, [data.update, updForm]);

  const saveUpdateCfg = async (values: Record<string, unknown>) => {
    setSavingUpd(true);
    try {
      await apiRequest('/api/system/update/config', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success('更新与代理设置已保存');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '保存失败');
    } finally {
      setSavingUpd(false);
    }
  };

  const handleCheck = async () => {
    setChecking(true);
    try {
      const cfg = updForm.getFieldsValue();
      const res = await apiRequest<{ update: UpdateCheckResult }>('/api/system/update/check', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(cfg),
      });
      setCheckResult(res.update);
    } catch (e) {
      message.error(e instanceof Error ? e.message : '检查更新失败');
    } finally {
      setChecking(false);
    }
  };

  const handleApply = () => {
    Modal.confirm({
      title: '确认在线更新并重启服务？',
      content: '面板将下载最新版本二进制并热替换当前程序，随后由 systemd 自动重启（约需 3~5 秒）。',
      onOk: async () => {
        setApplying(true);
        try {
          const cfg = updForm.getFieldsValue();
          const res = await apiRequest<{ message?: string }>('/api/system/update/apply', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(cfg),
          });
          message.success(res.message || '更新成功，正在等待服务重启...');
          setTimeout(() => {
            const timer = setInterval(async () => {
              try {
                const r = await fetch('/api/system/version');
                if (r.ok) {
                  clearInterval(timer);
                  message.success('新版本已启动，即将刷新页面...');
                  setTimeout(() => window.location.reload(), 800);
                }
              } catch {
                // 等待重启
              }
            }, 2000);
          }, 2000);
        } catch (e) {
          message.error(e instanceof Error ? e.message : '更新失败');
          setApplying(false);
        }
      },
    });
  };

  const handlePasswordChange = async (values: { old_password: string; new_password: string }) => {
    setSavingPwd(true);
    try {
      const res = await apiRequest<{ message?: string }>('/api/auth/password', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success(res.message || '密码已修改，请重新登录');
      pwdForm.resetFields();
      onLogout();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '修改密码失败');
    } finally {
      setSavingPwd(false);
    }
  };

  return (
    <Space direction="vertical" size={16} style={{ width: '100%' }}>
      <Card className="scifi-card" title={`在线更新与代理设置（当前版本 v${data.version}）`}>
        <Form form={updForm} layout="vertical" onFinish={saveUpdateCfg}>
          <Row gutter={16}>
            <Col xs={24} md={8}>
              <Form.Item name="proxy_url" label="HTTP / SOCKS5 代理（可选）">
                <Input placeholder="http://127.0.0.1:7890 或 socks5://..." />
              </Form.Item>
            </Col>
            <Col xs={24} md={8}>
              <Form.Item name="github_mirror" label="GitHub 镜像加速前缀（可选）">
                <Input placeholder="https://gh-proxy.com/" />
              </Form.Item>
            </Col>
            <Col xs={24} md={8}>
              <Form.Item name="repo" label="GitHub 仓库">
                <Input placeholder="ztoofar/backup-panel" />
              </Form.Item>
            </Col>
          </Row>
          <Space wrap>
            <Button type="primary" htmlType="submit" icon={<SaveOutlined />} loading={savingUpd}>
              保存更新配置
            </Button>
            <Button icon={<SyncOutlined />} loading={checking} onClick={handleCheck}>
              检查更新
            </Button>
            {checkResult && (
              <Button
                type="primary"
                ghost
                icon={<CloudDownloadOutlined />}
                loading={applying}
                onClick={handleApply}
              >
                {checkResult.has_update
                  ? `立即更新至 v${checkResult.latest_version} 并重启`
                  : `重新安装 v${checkResult.latest_version} 并重启`}
              </Button>
            )}
          </Space>
        </Form>

        {checkResult && (
          <Alert
            style={{ marginTop: 16 }}
            type={checkResult.has_update ? 'success' : 'info'}
            showIcon
            message={
              checkResult.has_update
                ? `发现新版本：v${checkResult.current_version} → v${checkResult.latest_version}`
                : `当前已是最新版本：v${checkResult.current_version}`
            }
            description={
              <div>
                <div className="mono" style={{ marginBottom: 6 }}>
                  下载地址：{checkResult.download_url}
                </div>
                <pre className="mono" style={{ whiteSpace: 'pre-wrap', margin: 0 }}>
                  {checkResult.release_notes || '无更新说明'}
                </pre>
              </div>
            }
          />
        )}
      </Card>

      <Card className="scifi-card" title={<Space><LockOutlined /><span>修改管理员密码</span></Space>} style={{ maxWidth: 480 }}>
        <Form form={pwdForm} layout="vertical" onFinish={handlePasswordChange}>
          <Form.Item name="old_password" label="原密码" rules={[{ required: true, message: '请输入原密码' }]}>
            <Input.Password />
          </Form.Item>
          <Form.Item
            name="new_password"
            label="新密码（至少 6 位）"
            rules={[
              { required: true, message: '请输入新密码' },
              { min: 6, message: '新密码长度不能少于 6 位' },
            ]}
          >
            <Input.Password />
          </Form.Item>
          <Button type="primary" danger htmlType="submit" loading={savingPwd}>
            更新密码
          </Button>
        </Form>
      </Card>
    </Space>
  );
}
