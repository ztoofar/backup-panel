import { useEffect, useState } from 'react';
import {
  Alert,
  Button,
  Card,
  Col,
  Divider,
  Form,
  Input,
  Row,
  Space,
  Switch,
  Typography,
  Upload,
  message,
} from 'antd';
import {
  CloudUploadOutlined,
  InboxOutlined,
  KeyOutlined,
  LinkOutlined,
  SaveOutlined,
} from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { DashboardData } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
}

export default function BaiduPage({ data, onRefresh }: Props) {
  const [form] = Form.useForm();
  const [saving, setSaving] = useState(false);
  const [authUrl, setAuthUrl] = useState('');
  const [authCode, setAuthCode] = useState('');
  const [submittingCode, setSubmittingCode] = useState(false);

  const [browserSubdir, setBrowserSubdir] = useState('');
  const [uploadingBrowser, setUploadingBrowser] = useState(false);

  const [serverLocalPath, setServerLocalPath] = useState('');
  const [serverSubdir, setServerSubdir] = useState('');
  const [uploadingServer, setUploadingServer] = useState(false);

  useEffect(() => {
    form.setFieldsValue(data.baidu);
  }, [data.baidu, form]);

  const saveConfig = async (values: Record<string, unknown>) => {
    setSaving(true);
    try {
      await apiRequest('/api/settings/baidu', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success('百度网盘配置已保存');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '保存失败');
    } finally {
      setSaving(false);
    }
  };

  const fetchAuthUrl = async () => {
    try {
      const res = await apiRequest<{ auth_url: string }>('/api/baidu/auth-url');
      setAuthUrl(res.auth_url);
      window.open(res.auth_url, '_blank');
    } catch (e) {
      message.error(e instanceof Error ? e.message : '获取授权链接失败');
    }
  };

  const submitCode = async () => {
    if (!authCode.trim()) {
      message.warning('请先粘贴授权码 code');
      return;
    }
    setSubmittingCode(true);
    try {
      await apiRequest('/api/baidu/authorize', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ code: authCode.trim() }),
      });
      setAuthCode('');
      message.success('百度网盘授权成功！');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '授权失败');
    } finally {
      setSubmittingCode(false);
    }
  };

  const handleServerPathUpload = async () => {
    if (!serverLocalPath.trim()) {
      message.warning('请输入服务器本地文件或目录路径');
      return;
    }
    setUploadingServer(true);
    try {
      const res = await apiRequest<{ message?: string }>('/api/baidu/upload-local-path', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          local_path: serverLocalPath.trim(),
          remote_subdir: serverSubdir.trim() || undefined,
        }),
      });
      message.success(res.message || '上传完成');
    } catch (e) {
      message.error(e instanceof Error ? e.message : '上传失败');
    } finally {
      setUploadingServer(false);
    }
  };

  const bs = data.baidu_status;

  return (
    <Space direction="vertical" size={16} style={{ width: '100%' }}>
      <Card className="scifi-card" title="百度网盘应用配置与 OAuth 授权">
        <Alert
          type={bs.authorized ? (bs.expired ? 'warning' : 'success') : 'info'}
          showIcon
          style={{ marginBottom: 16 }}
          message={
            bs.authorized
              ? `已授权（剩余约 ${Math.floor(bs.remaining_seconds / 86400)} 天 ${Math.floor((bs.remaining_seconds % 86400) / 3600)} 小时，到期前自动刷新）`
              : '尚未完成百度网盘授权，请填写 AppKey / SecretKey 保存后点击下方获取授权链接'
          }
        />

        <Form form={form} layout="vertical" onFinish={saveConfig}>
          <Row gutter={16}>
            <Col xs={24} md={12}>
              <Form.Item name="client_id" label="Client ID (AppKey)">
                <Input placeholder="百度开放平台 AppKey" />
              </Form.Item>
            </Col>
            <Col xs={24} md={12}>
              <Form.Item name="client_secret" label="Client Secret (SecretKey)">
                <Input.Password placeholder="百度开放平台 SecretKey" />
              </Form.Item>
            </Col>
            <Col xs={24} md={12}>
              <Form.Item name="redirect_uri" label="Redirect URI">
                <Input placeholder="oob" />
              </Form.Item>
            </Col>
            <Col xs={24} md={12}>
              <Form.Item name="remote_base_path" label="网盘基础保存路径（需位于 /apps/ 应用目录内）">
                <Input placeholder="/apps/homebackup/" />
              </Form.Item>
            </Col>
          </Row>
          <Form.Item name="overwrite" label="同名文件直接覆盖（关闭则自动重命名）" valuePropName="checked">
            <Switch />
          </Form.Item>
          <Space wrap>
            <Button type="primary" htmlType="submit" icon={<SaveOutlined />} loading={saving}>
              保存网盘配置
            </Button>
            <Button icon={<LinkOutlined />} onClick={fetchAuthUrl}>
              1. 获取百度授权链接
            </Button>
          </Space>
        </Form>

        {authUrl && (
          <Alert
            style={{ marginTop: 14 }}
            type="info"
            message="请打开以下链接登录百度网盘并复制页面显示的授权码 code："
            description={
              <Typography.Link href={authUrl} target="_blank" className="mono">
                {authUrl}
              </Typography.Link>
            }
          />
        )}

        <Divider />

        <Space.Compact style={{ width: '100%', maxWidth: 560 }}>
          <Input
            prefix={<KeyOutlined />}
            placeholder="2. 粘贴百度返回的授权码 code"
            value={authCode}
            onChange={(e) => setAuthCode(e.target.value)}
            onPressEnter={submitCode}
          />
          <Button type="primary" loading={submittingCode} onClick={submitCode}>
            提交授权码
          </Button>
        </Space.Compact>
      </Card>

      <Row gutter={[16, 16]}>
        <Col xs={24} lg={12}>
          <Card className="scifi-card" title="方式 A：从本机浏览器拖拽/选择上传">
            <Space direction="vertical" style={{ width: '100%' }} size={12}>
              <Input
                addonBefore="网盘子目录"
                placeholder="可选，如 manual/2026"
                value={browserSubdir}
                onChange={(e) => setBrowserSubdir(e.target.value)}
              />
              <Upload.Dragger
                multiple={false}
                showUploadList={false}
                disabled={uploadingBrowser}
                customRequest={async ({ file, onSuccess, onError }) => {
                  setUploadingBrowser(true);
                  try {
                    const fd = new FormData();
                    fd.append('remote_subdir', browserSubdir);
                    fd.append('file', file as Blob);
                    const res = await apiRequest<{ message?: string }>('/api/baidu/upload-file', {
                      method: 'POST',
                      body: fd,
                    });
                    message.success(res.message || '上传成功');
                    onSuccess?.(res);
                  } catch (e) {
                    const err = e instanceof Error ? e : new Error('上传失败');
                    message.error(err.message);
                    onError?.(err);
                  } finally {
                    setUploadingBrowser(false);
                  }
                }}
              >
                <p className="ant-upload-drag-icon">
                  <InboxOutlined />
                </p>
                <p className="ant-upload-text">
                  {uploadingBrowser ? '正在分片上传到百度网盘...' : '点击或拖拽文件到此区域上传'}
                </p>
                <p className="ant-upload-hint">后端自动按 4MB 流式分片上传并校验 MD5</p>
              </Upload.Dragger>
            </Space>
          </Card>
        </Col>

        <Col xs={24} lg={12}>
          <Card className="scifi-card" title="方式 B：上传服务器上的本地文件/目录">
            <Space direction="vertical" style={{ width: '100%' }} size={12}>
              <Input
                addonBefore="本地路径"
                placeholder="例如：/var/log/nginx 或 /backup/shell.tar.gz"
                value={serverLocalPath}
                onChange={(e) => setServerLocalPath(e.target.value)}
              />
              <Input
                addonBefore="网盘子目录"
                placeholder="可选，如 server-logs"
                value={serverSubdir}
                onChange={(e) => setServerSubdir(e.target.value)}
              />
              <Button
                type="primary"
                icon={<CloudUploadOutlined />}
                loading={uploadingServer}
                onClick={handleServerPathUpload}
              >
                立即上传到百度网盘
              </Button>
            </Space>
          </Card>
        </Col>
      </Row>
    </Space>
  );
}
