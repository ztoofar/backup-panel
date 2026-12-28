import { useEffect, useState } from 'react';
import { Alert, App, Button, Card, Col, Form, Input, InputNumber, Row, Space, Typography, Upload } from 'antd';
import {
  ApiOutlined,
  CloudDownloadOutlined,
  DownloadOutlined,
  LockOutlined,
  SaveOutlined,
  SyncOutlined,
  UploadOutlined,
} from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { DashboardData, UpdateCheckResult } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
  onLogout: () => void;
}

function parseListenAddr(addr: string): { host: string; port: number } {
  const idx = addr.lastIndexOf(':');
  if (idx > 0) {
    const host = addr.slice(0, idx);
    const port = Number(addr.slice(idx + 1)) || 8080;
    return { host, port };
  }
  return { host: '0.0.0.0', port: 8080 };
}

export default function SystemPage({ data, onRefresh, onLogout }: Props) {
  const { message, modal } = App.useApp();
  const [serverForm] = Form.useForm();
  const [updForm] = Form.useForm();
  const [pwdForm] = Form.useForm();
  const [savingServer, setSavingServer] = useState(false);
  const [newPortUrl, setNewPortUrl] = useState('');
  const [savingUpd, setSavingUpd] = useState(false);
  const [checking, setChecking] = useState(false);
  const [applying, setApplying] = useState(false);
  const [checkResult, setCheckResult] = useState<UpdateCheckResult | null>(null);
  const [savingPwd, setSavingPwd] = useState(false);
  const [importing, setImporting] = useState(false);

  const handleExportConfig = async () => {
    try {
      const res = await apiRequest<{ config: Record<string, unknown> }>('/api/system/config/export');
      const blob = new Blob([JSON.stringify(res.config, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = `backup-panel-config-${new Date().toISOString().slice(0, 10)}.json`;
      a.click();
      URL.revokeObjectURL(url);
      message.success('配置文件已导出');
    } catch (e) {
      message.error(e instanceof Error ? e.message : '导出失败');
    }
  };

  const handleImportFile = async (file: File) => {
    setImporting(true);
    try {
      const text = await file.text();
      const parsed = JSON.parse(text);
      const payload = parsed.config ? parsed.config : parsed;
      const res = await apiRequest<{ message?: string }>('/api/system/config/import', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
      });
      message.success(res.message || '配置导入成功');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '导入失败，请确认 JSON 格式正确');
    } finally {
      setImporting(false);
    }
  };

  useEffect(() => {
    const parsed = parseListenAddr(data.listen_addr || '0.0.0.0:8080');
    serverForm.setFieldsValue(parsed);
    updForm.setFieldsValue(data.update);
  }, [data.listen_addr, data.update, serverForm, updForm]);

  const handleSaveServer = (values: { host: string; port: number }) => {
    modal.confirm({
      title: `确认将面板监听端口修改为 ${values.port} 并重启？`,
      content: '保存后服务将自动重启并使用新端口监听，请确保服务器防火墙/安全组已放行新端口。',
      onOk: async () => {
        setSavingServer(true);
        try {
          const res = await apiRequest<{ message?: string; port: number }>('/api/system/server', {
            method: 'PUT',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({
              host: values.host.trim() || '0.0.0.0',
              port: Number(values.port),
              restart: true,
            }),
          });
          const targetUrl = `${window.location.protocol}//${window.location.hostname}:${res.port}`;
          setNewPortUrl(targetUrl);
          message.success(res.message || '端口已修改，服务正在重启...');
          setTimeout(() => {
            window.location.href = targetUrl;
          }, 3500);
        } catch (e) {
          message.error(e instanceof Error ? e.message : '修改端口失败');
        } finally {
          setSavingServer(false);
        }
      },
    });
  };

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
      if (res.update.has_update) {
        message.info(`发现新版本 v${res.update.latest_version}，可点击按钮立即更新`);
      } else {
        message.success(`当前已是最新版本 v${res.update.current_version}`);
      }
    } catch (e) {
      message.error(e instanceof Error ? e.message : '检查更新失败');
    } finally {
      setChecking(false);
    }
  };

  const handleApply = () => {
    modal.confirm({
      title: '确认在线更新并重启服务？',
      content: '面板将下载最新版本二进制并热替换当前程序，随后由 systemd 自动重启（约需 3~5 秒）。',
      onOk: async () => {
        setApplying(true);
        const hideLoading = message.loading('正在通过配置的网络/代理下载新版本，请稍候...', 0);
        try {
          const cfg = updForm.getFieldsValue();
          const res = await apiRequest<{ message?: string }>('/api/system/update/apply', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(cfg),
          });
          hideLoading();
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
          hideLoading();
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
    <div className="page-stack">
      <Card
        className="scifi-card"
        title={
          <Space>
            <ApiOutlined />
            <span>面板监听端口设置（当前：{data.listen_addr}）</span>
          </Space>
        }
      >
        <Form form={serverForm} layout="vertical" onFinish={handleSaveServer}>
          <Row gutter={16} align="bottom">
            <Col xs={24} sm={10} md={8}>
              <Form.Item name="host" label="监听地址" rules={[{ required: true }]} style={{ marginBottom: 0 }}>
                <Input placeholder="0.0.0.0" />
              </Form.Item>
            </Col>
            <Col xs={24} sm={8} md={6}>
              <Form.Item
                name="port"
                label="监听端口"
                rules={[{ required: true, message: '请输入端口' }]}
                style={{ marginBottom: 0 }}
              >
                <InputNumber min={1} max={65535} style={{ width: '100%' }} />
              </Form.Item>
            </Col>
            <Col xs={24} sm={6} md={10}>
              <Button type="primary" htmlType="submit" icon={<SaveOutlined />} loading={savingServer}>
                保存并重启生效
              </Button>
            </Col>
          </Row>
        </Form>
        {newPortUrl && (
          <Alert
            style={{ marginTop: 14 }}
            type="success"
            showIcon
            message="服务正在重启，3 秒后自动跳转至新地址："
            description={
              <Typography.Link href={newPortUrl}>{newPortUrl}</Typography.Link>
            }
          />
        )}
      </Card>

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

      <Row gutter={[16, 16]} className="equal-height-row">
        <Col xs={24} lg={12}>
          <Card className="scifi-card" title="配置迁移（导入 / 导出）">
            <Typography.Paragraph type="secondary" style={{ marginBottom: 14 }}>
              导出所有备份任务、定时调度、百度网盘和企业微信配置（不包含管理员密码与监听端口），方便快速迁移到新服务器。
            </Typography.Paragraph>
            <Space wrap>
              <Button icon={<DownloadOutlined />} onClick={() => void handleExportConfig()}>
                导出配置 JSON
              </Button>
              <Upload
                accept=".json"
                showUploadList={false}
                beforeUpload={(file) => {
                  void handleImportFile(file);
                  return false;
                }}
              >
                <Button icon={<UploadOutlined />} loading={importing}>
                  导入配置 JSON
                </Button>
              </Upload>
            </Space>
          </Card>
        </Col>
        <Col xs={24} lg={12}>
          <Card className="scifi-card" title={<Space><LockOutlined /><span>修改管理员密码</span></Space>}>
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
        </Col>
      </Row>
    </div>
  );
}
