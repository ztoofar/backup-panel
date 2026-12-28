import { useEffect, useRef, useState } from 'react';
import {
  Alert,
  App,
  Button,
  Card,
  Col,
  Divider,
  Form,
  Input,
  Progress,
  Row,
  Space,
  Switch,
  Typography,
  Upload,
} from 'antd';
import {
  CloudUploadOutlined,
  InboxOutlined,
  KeyOutlined,
  LinkOutlined,
  SaveOutlined,
} from '@ant-design/icons';
import { apiRequest, formatBytes } from '../api/client';
import type { DashboardData, UploadProgress } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
}

function genUploadId(): string {
  return typeof crypto !== 'undefined' && crypto.randomUUID
    ? crypto.randomUUID()
    : `u_${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;
}

export default function BaiduPage({ data, onRefresh }: Props) {
  const { message } = App.useApp();
  const [form] = Form.useForm();
  const [saving, setSaving] = useState(false);
  const [authUrl, setAuthUrl] = useState('');
  const [authCode, setAuthCode] = useState('');
  const [submittingCode, setSubmittingCode] = useState(false);

  // 方式 A：浏览器上传双阶段进度（浏览器->服务器 + 服务器->百度网盘）
  const [browserSubdir, setBrowserSubdir] = useState('');
  const [uploadingBrowser, setUploadingBrowser] = useState(false);
  const [browserStage1Pct, setBrowserStage1Pct] = useState(0);
  const [browserStage1Text, setBrowserStage1Text] = useState('');
  const [browserCloudProgress, setBrowserCloudProgress] = useState<UploadProgress | null>(null);
  const browserPollRef = useRef<number | null>(null);

  // 方式 B：服务器本地路径上传进度
  const [serverLocalPath, setServerLocalPath] = useState('');
  const [serverSubdir, setServerSubdir] = useState('');
  const [uploadingServer, setUploadingServer] = useState(false);
  const [serverProgress, setServerProgress] = useState<UploadProgress | null>(null);
  const serverPollRef = useRef<number | null>(null);

  useEffect(() => {
    form.setFieldsValue(data.baidu);
  }, [data.baidu, form]);

  useEffect(() => {
    return () => {
      if (browserPollRef.current) window.clearInterval(browserPollRef.current);
      if (serverPollRef.current) window.clearInterval(serverPollRef.current);
    };
  }, []);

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
      message.success('已生成百度授权链接，请在页面或新窗口完成授权');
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

  const uploadViaXhr = (file: File, subdir: string) => {
    return new Promise<{ message?: string }>((resolve, reject) => {
      const uploadId = genUploadId();
      setBrowserStage1Pct(0);
      setBrowserStage1Text(`正在上传至面板服务器：0% (0 / ${formatBytes(file.size)})`);
      setBrowserCloudProgress(null);

      // 开始轮询服务端到百度网盘的分片上传进度
      if (browserPollRef.current) window.clearInterval(browserPollRef.current);
      browserPollRef.current = window.setInterval(async () => {
        try {
          const r = await apiRequest<{ progress: UploadProgress | null }>(
            `/api/baidu/upload-progress/${uploadId}`,
          );
          if (r.progress) {
            setBrowserCloudProgress(r.progress);
          }
        } catch {
          // 忽略轮询瞬时错误
        }
      }, 600);

      const xhr = new XMLHttpRequest();
      xhr.open('POST', `/api/baidu/upload-file?upload_id=${encodeURIComponent(uploadId)}`);
      xhr.withCredentials = true;

      xhr.upload.onprogress = (ev) => {
        if (ev.lengthComputable) {
          const pct = Math.min(100, Math.round((ev.loaded / ev.total) * 100));
          setBrowserStage1Pct(pct);
          setBrowserStage1Text(
            pct < 100
              ? `1/2 上传至面板服务器：${pct}% (${formatBytes(ev.loaded)} / ${formatBytes(ev.total)})`
              : `1/2 已传至面板服务器 (${formatBytes(ev.total)})，正在分片上传到百度网盘...`,
          );
        }
      };

      xhr.onload = () => {
        if (browserPollRef.current) {
          window.clearInterval(browserPollRef.current);
          browserPollRef.current = null;
        }
        let body: { message?: string; error?: string } = {};
        try {
          body = JSON.parse(xhr.responseText);
        } catch {
          // ignore
        }
        if (xhr.status >= 200 && xhr.status < 300) {
          setBrowserStage1Pct(100);
          setBrowserCloudProgress((prev) =>
            prev
              ? { ...prev, phase: 'done', percent: 100, message: body.message || '上传成功' }
              : {
                  id: uploadId,
                  file_name: file.name,
                  remote_path: '',
                  phase: 'done',
                  current_file_index: 1,
                  total_files: 1,
                  uploaded_parts: 1,
                  total_parts: 1,
                  uploaded_bytes: file.size,
                  total_bytes: file.size,
                  percent: 100,
                  message: body.message || '上传成功',
                },
          );
          resolve(body);
        } else {
          const errMsg = body.error || `上传失败 (${xhr.status})`;
          setBrowserCloudProgress((prev) =>
            prev ? { ...prev, phase: 'error', message: errMsg } : null,
          );
          reject(new Error(errMsg));
        }
      };

      xhr.onerror = () => {
        if (browserPollRef.current) {
          window.clearInterval(browserPollRef.current);
          browserPollRef.current = null;
        }
        reject(new Error('网络错误，上传中断'));
      };

      const fd = new FormData();
      fd.append('remote_subdir', subdir);
      fd.append('file', file);
      xhr.send(fd);
    });
  };

  const handleServerPathUpload = async () => {
    if (!serverLocalPath.trim()) {
      message.warning('请输入服务器本地文件或目录路径');
      return;
    }
    const uploadId = genUploadId();
    setUploadingServer(true);
    setServerProgress({
      id: uploadId,
      file_name: serverLocalPath.trim(),
      remote_path: '',
      phase: 'hashing',
      current_file_index: 1,
      total_files: 1,
      uploaded_parts: 0,
      total_parts: 0,
      uploaded_bytes: 0,
      total_bytes: 0,
      percent: 5,
      message: '准备上传...',
    });

    if (serverPollRef.current) window.clearInterval(serverPollRef.current);
    serverPollRef.current = window.setInterval(async () => {
      try {
        const r = await apiRequest<{ progress: UploadProgress | null }>(
          `/api/baidu/upload-progress/${uploadId}`,
        );
        if (r.progress) setServerProgress(r.progress);
      } catch {
        // ignore
      }
    }, 600);

    try {
      const res = await apiRequest<{ message?: string }>('/api/baidu/upload-local-path', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          local_path: serverLocalPath.trim(),
          remote_subdir: serverSubdir.trim() || undefined,
          upload_id: uploadId,
        }),
      });
      setServerProgress((prev) =>
        prev ? { ...prev, phase: 'done', percent: 100, message: res.message || '上传完成' } : null,
      );
      message.success(res.message || '上传完成');
    } catch (e) {
      const errMsg = e instanceof Error ? e.message : '上传失败';
      setServerProgress((prev) => (prev ? { ...prev, phase: 'error', message: errMsg } : null));
      message.error(errMsg);
    } finally {
      if (serverPollRef.current) {
        window.clearInterval(serverPollRef.current);
        serverPollRef.current = null;
      }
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
                    const res = await uploadViaXhr(file as File, browserSubdir);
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
                  {uploadingBrowser ? '正在上传中，请勿关闭页面...' : '点击或拖拽文件到此区域上传'}
                </p>
                <p className="ant-upload-hint">支持实时显示传输进度与 4MB 分片上传进度</p>
              </Upload.Dragger>

              {(uploadingBrowser || browserStage1Text) && (
                <div style={{ paddingTop: 4 }}>
                  <Typography.Text type="secondary" style={{ fontSize: 12 }}>
                    {browserStage1Text}
                  </Typography.Text>
                  <Progress
                    percent={browserStage1Pct}
                    size="small"
                    status={browserStage1Pct < 100 && uploadingBrowser ? 'active' : 'normal'}
                  />
                </div>
              )}

              {browserCloudProgress && browserCloudProgress.phase !== 'receiving' && (
                <div>
                  <Typography.Text style={{ fontSize: 12 }}>
                    2/2 百度网盘分片上传：{browserCloudProgress.message}
                    {browserCloudProgress.total_bytes > 0
                      ? ` (${formatBytes(browserCloudProgress.uploaded_bytes)} / ${formatBytes(browserCloudProgress.total_bytes)})`
                      : ''}
                  </Typography.Text>
                  <Progress
                    percent={browserCloudProgress.percent}
                    size="small"
                    status={
                      browserCloudProgress.phase === 'error'
                        ? 'exception'
                        : browserCloudProgress.phase === 'done'
                          ? 'success'
                          : 'active'
                    }
                  />
                </div>
              )}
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

              {serverProgress && (
                <div style={{ paddingTop: 6 }}>
                  <Typography.Text className="mono" style={{ display: 'block', marginBottom: 4 }}>
                    {serverProgress.total_files > 1
                      ? `[${serverProgress.current_file_index}/${serverProgress.total_files}] `
                      : ''}
                    {serverProgress.file_name} — {serverProgress.message}
                  </Typography.Text>
                  <Progress
                    percent={serverProgress.percent}
                    size="small"
                    status={
                      serverProgress.phase === 'error'
                        ? 'exception'
                        : serverProgress.phase === 'done'
                          ? 'success'
                          : 'active'
                    }
                  />
                </div>
              )}
            </Space>
          </Card>
        </Col>
      </Row>
    </Space>
  );
}
