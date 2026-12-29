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
  InputNumber,
  Popconfirm,
  Progress,
  Row,
  Select,
  Space,
  Switch,
  Table,
  Typography,
  Upload,
} from 'antd';
import {
  ArrowLeftOutlined,
  CloudUploadOutlined,
  DeleteOutlined,
  FileOutlined,
  FolderOutlined,
  InboxOutlined,
  KeyOutlined,
  LinkOutlined,
  ReloadOutlined,
  SaveOutlined,
} from '@ant-design/icons';
import { apiRequest, formatBytes } from '../api/client';
import { md5Bytes } from '../utils/md5';
import type { DashboardData, RemoteFileItem, UploadProgress } from '../types';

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

  // 方式 A：浏览器本地 4MB 切片直传百度网盘（不落盘服务器）
  const [browserSubdir, setBrowserSubdir] = useState('');
  const [uploadingBrowser, setUploadingBrowser] = useState(false);
  const [directProgress, setDirectProgress] = useState<{
    percent: number;
    status: 'active' | 'success' | 'exception';
    text: string;
  } | null>(null);

  // 方式 B：服务器本地路径上传进度
  const [serverLocalPath, setServerLocalPath] = useState('');
  const [serverSubdir, setServerSubdir] = useState('');
  const [uploadingServer, setUploadingServer] = useState(false);
  const [serverProgress, setServerProgress] = useState<UploadProgress | null>(null);
  const serverPollRef = useRef<number | null>(null);

  // 网盘文件浏览
  const [remoteDir, setRemoteDir] = useState(data.baidu.remote_base_path || '/apps/homebackup/');
  const [remoteFiles, setRemoteFiles] = useState<RemoteFileItem[]>([]);
  const [loadingRemote, setLoadingRemote] = useState(false);

  useEffect(() => {
    form.setFieldsValue(data.baidu);
  }, [data.baidu, form]);

  const loadRemoteFiles = async (dir?: string) => {
    const target = dir ?? remoteDir;
    setLoadingRemote(true);
    try {
      const res = await apiRequest<{ dir: string; files: RemoteFileItem[] }>(
        `/api/baidu/remote-files?dir=${encodeURIComponent(target)}`,
      );
      setRemoteDir(res.dir);
      setRemoteFiles(res.files || []);
    } catch (e) {
      message.error(e instanceof Error ? e.message : '加载网盘目录失败');
    } finally {
      setLoadingRemote(false);
    }
  };

  const handleDeleteRemote = async (path: string) => {
    try {
      const res = await apiRequest<{ message?: string }>('/api/baidu/remote-files/delete', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ path }),
      });
      message.success(res.message || '已删除');
      void loadRemoteFiles();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '删除失败');
    }
  };

  const goParentDir = () => {
    const clean = remoteDir.replace(/\/+$/, '');
    const baseClean = (data.baidu.remote_base_path || '/apps').replace(/\/+$/, '');
    if (clean === baseClean || !clean.includes('/')) return;
    const parent = clean.slice(0, clean.lastIndexOf('/')) || '/';
    void loadRemoteFiles(parent);
  };

  useEffect(() => {
    return () => {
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

  const uploadPartXhr = (
    remotePath: string,
    uploadid: string,
    partseq: number,
    chunk: Blob,
    onChunkProgress: (loaded: number) => void,
  ) => {
    return new Promise<void>((resolve, reject) => {
      const qs = new URLSearchParams({
        remote_path: remotePath,
        uploadid,
        partseq: String(partseq),
      });
      const xhr = new XMLHttpRequest();
      xhr.open('POST', `/api/baidu/direct/part?${qs}`);
      xhr.withCredentials = true;
      xhr.setRequestHeader('Content-Type', 'application/octet-stream');
      xhr.upload.onprogress = (ev) => {
        if (ev.lengthComputable) onChunkProgress(ev.loaded);
      };
      xhr.onload = () => {
        if (xhr.status >= 200 && xhr.status < 300) {
          resolve();
        } else {
          let err = `分片 ${partseq + 1} 上传失败 (${xhr.status})`;
          try {
            const body = JSON.parse(xhr.responseText);
            if (body.error) err = body.error;
          } catch {
            // ignore
          }
          reject(new Error(err));
        }
      };
      xhr.onerror = () => reject(new Error(`分片 ${partseq + 1} 网络中断`));
      xhr.send(chunk);
    });
  };

  const uploadDirectToBaidu = async (file: File, subdir: string) => {
    const chunkSizeMb = [4, 16, 32].includes(data.baidu.chunk_size_mb)
      ? data.baidu.chunk_size_mb
      : 4;
    const chunkSize = chunkSizeMb * 1024 * 1024;
    const concurrency = Math.max(1, Math.min(8, Number(data.baidu.upload_concurrency) || 3));
    const totalParts = Math.max(1, Math.ceil(file.size / chunkSize));
    const blockList: string[] = [];

    // 1. 浏览器本地流式切片计算每片 MD5（不占用服务器磁盘）
    for (let i = 0; i < totalParts; i++) {
      const start = i * chunkSize;
      const end = Math.min(file.size, start + chunkSize);
      const slice = file.slice(start, end);
      const buf = await slice.arrayBuffer();
      blockList.push(md5Bytes(new Uint8Array(buf)));
      const pct = Math.min(10, Math.round(((i + 1) / totalParts) * 10));
      setDirectProgress({
        percent: pct,
        status: 'active',
        text: `正在本地校验分片 MD5 (${i + 1}/${totalParts}，${chunkSizeMb}MB/片)...`,
      });
    }

    // 2. 预创建文件
    setDirectProgress({ percent: 12, status: 'active', text: '正在向百度网盘预创建文件...' });
    const pre = await apiRequest<{ uploadid: string; remote_path: string }>(
      '/api/baidu/direct/precreate',
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          file_name: file.name,
          remote_subdir: subdir.trim() || undefined,
          size: file.size,
          block_list: blockList,
        }),
      },
    );

    // 3. 多路并发直转百度网盘（实时统计总字节与上传速率）
    const partLoaded = new Array<number>(totalParts).fill(0);
    let completedParts = 0;
    let nextIdx = 0;
    const startedAt = Date.now();

    const updateProgressText = () => {
      const totalLoaded = Math.min(
        file.size,
        partLoaded.reduce((acc, v) => acc + v, 0),
      );
      const elapsedSec = Math.max(0.2, (Date.now() - startedAt) / 1000);
      const speed = formatBytes(Math.round(totalLoaded / elapsedSec)) + '/s';
      const pct =
        file.size > 0
          ? Math.min(96, 12 + Math.round((totalLoaded / file.size) * 84))
          : 95;
      setDirectProgress({
        percent: pct,
        status: 'active',
        text: `并发直传中 (${concurrency}路 · ${completedParts}/${totalParts}片) · ${formatBytes(totalLoaded)} / ${formatBytes(file.size)} · ${speed}`,
      });
    };

    const workerCount = Math.min(concurrency, totalParts);
    const workers = Array.from({ length: workerCount }, async () => {
      while (true) {
        const idx = nextIdx++;
        if (idx >= totalParts) break;
        const start = idx * chunkSize;
        const end = Math.min(file.size, start + chunkSize);
        const chunk = file.slice(start, end);
        const expectedLen = end - start;

        await uploadPartXhr(pre.remote_path, pre.uploadid, idx, chunk, (loaded) => {
          partLoaded[idx] = Math.min(expectedLen, loaded);
          updateProgressText();
        });
        partLoaded[idx] = expectedLen;
        completedParts += 1;
        updateProgressText();
      }
    });

    await Promise.all(workers);

    // 4. 合并文件
    setDirectProgress({ percent: 98, status: 'active', text: '正在百度网盘合并文件...' });
    const res = await apiRequest<{ message?: string }>('/api/baidu/direct/create', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        remote_path: pre.remote_path,
        size: file.size,
        uploadid: pre.uploadid,
        block_list: blockList,
      }),
    });

    setDirectProgress({
      percent: 100,
      status: 'success',
      text: res.message || `上传成功：${pre.remote_path}`,
    });
    return res;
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
    <div className="page-stack">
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
            <Col xs={24} md={12}>
              <Form.Item name="chunk_size_mb" label="分片大小（普通用户选 4MB，会员可选 16/32MB）">
                <Select
                  options={[
                    { value: 4, label: '4 MB（普通用户 / 通用默认）' },
                    { value: 16, label: '16 MB（普通会员）' },
                    { value: 32, label: '32 MB（超级会员 SVIP）' },
                  ]}
                />
              </Form.Item>
            </Col>
            <Col xs={24} md={12}>
              <Form.Item name="upload_concurrency" label="并发上传分片数（建议 3~4 路）">
                <InputNumber min={1} max={8} style={{ width: '100%' }} />
              </Form.Item>
            </Col>
          </Row>
          <Row gutter={16}>
            <Col xs={24} md={8}>
              <Form.Item name="overwrite" label="同名文件直接覆盖（关闭则自动重命名）" valuePropName="checked">
                <Switch />
              </Form.Item>
            </Col>
            <Col xs={24} md={8}>
              <Form.Item
                name="archive_by_date"
                label="按日期子目录归档（如 /apps/.../2026-12-28/）"
                valuePropName="checked"
              >
                <Switch />
              </Form.Item>
            </Col>
            <Col xs={24} md={8}>
              <Form.Item
                name="retain_days"
                label="归档自动保留天数（0 = 不自动清理）"
                tooltip="开启“按日期子目录归档”且大于 0 时，每次上传成功后自动清理早于该天数的远端日期目录"
              >
                <InputNumber min={0} max={3650} style={{ width: '100%' }} placeholder="0 表示永久保留" />
              </Form.Item>
            </Col>
          </Row>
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

      <Row gutter={[16, 16]} className="equal-height-row">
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
                    const res = await uploadDirectToBaidu(file as File, browserSubdir);
                    message.success(res.message || '上传成功');
                    onSuccess?.(res);
                  } catch (e) {
                    const err = e instanceof Error ? e : new Error('上传失败');
                    setDirectProgress({ percent: 0, status: 'exception', text: err.message });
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
                  {uploadingBrowser ? '正在直传百度网盘，请勿关闭页面...' : '点击或拖拽文件到此区域直传网盘'}
                </p>
                <p className="ant-upload-hint">
                  浏览器本地切片多路并发直传（当前 {data.baidu.chunk_size_mb || 4}MB × {data.baidu.upload_concurrency || 3} 并发），不占用服务器磁盘
                </p>
              </Upload.Dragger>

              {directProgress && (
                <div style={{ paddingTop: 4 }}>
                  <Typography.Text style={{ fontSize: 12 }}>
                    {directProgress.text}
                  </Typography.Text>
                  <Progress
                    percent={directProgress.percent}
                    size="small"
                    status={directProgress.status}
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
      <Card
        className="scifi-card"
        title={
          <Space>
            <FolderOutlined />
            <span>网盘文件浏览</span>
            <Typography.Text type="secondary" className="mono">
              {remoteDir}
            </Typography.Text>
          </Space>
        }
        extra={
          <Space>
            <Button size="small" icon={<ArrowLeftOutlined />} onClick={goParentDir}>
              返回上级
            </Button>
            <Button
              size="small"
              type="primary"
              ghost
              icon={<ReloadOutlined />}
              loading={loadingRemote}
              onClick={() => void loadRemoteFiles()}
            >
              加载 / 刷新
            </Button>
          </Space>
        }
      >
        <Table<RemoteFileItem>
          size="small"
          rowKey="fs_id"
          loading={loadingRemote}
          dataSource={remoteFiles}
          pagination={{ pageSize: 10, hideOnSinglePage: true }}
          columns={[
            {
              title: '名称',
              dataIndex: 'server_filename',
              render: (v: string, r) =>
                r.isdir === 1 ? (
                  <Typography.Link onClick={() => void loadRemoteFiles(r.path)}>
                    <Space size={6}>
                      <FolderOutlined />
                      <span className="mono">{v}/</span>
                    </Space>
                  </Typography.Link>
                ) : (
                  <Space size={6}>
                    <FileOutlined />
                    <span className="mono">{v}</span>
                  </Space>
                ),
            },
            {
              title: '大小',
              dataIndex: 'size',
              width: 120,
              render: (v: number, r) => (r.isdir === 1 ? '-' : formatBytes(v)),
            },
            {
              title: '修改时间',
              dataIndex: 'server_mtime',
              width: 170,
              render: (v: number) => (v ? new Date(v * 1000).toLocaleString('zh-CN') : '-'),
            },
            {
              title: '操作',
              width: 90,
              render: (_, r) => (
                <Popconfirm
                  title={`确认从百度网盘删除 ${r.server_filename}？`}
                  onConfirm={() => void handleDeleteRemote(r.path)}
                >
                  <Button size="small" danger icon={<DeleteOutlined />} />
                </Popconfirm>
              ),
            },
          ]}
        />
      </Card>
    </div>
  );
}
