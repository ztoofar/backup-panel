import { useCallback, useEffect, useRef, useState } from 'react';
import {
  App,
  Button,
  Card,
  Col,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Progress,
  Row,
  Select,
  Space,
  Switch,
  Table,
  Tag,
  Typography,
} from 'antd';
import {
  DeleteOutlined,
  EditOutlined,
  ExperimentOutlined,
  KeyOutlined,
  PlusOutlined,
  UploadOutlined,
} from '@ant-design/icons';
import { apiRequest, formatBytes } from '../api/client';
import type { BackupProgress, BackupTask, SshKeyItem, TaskResult } from '../types';

interface Props {
  tasks: BackupTask[];
  activeBackup?: BackupProgress | null;
  onRefresh: () => void;
}

export default function TasksPage({ tasks, activeBackup, onRefresh }: Props) {
  const { message } = App.useApp();
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<BackupTask | null>(null);
  const [saving, setSaving] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [sshKeys, setSshKeys] = useState<SshKeyItem[]>([]);
  const [loadingKeys, setLoadingKeys] = useState(false);
  const [uploadingKey, setUploadingKey] = useState(false);
  const [keyManagerOpen, setKeyManagerOpen] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [form] = Form.useForm();
  const taskType = Form.useWatch('type', form) || 'local_path';
  const sshKeyPath = Form.useWatch('ssh_key_path', form) || '';

  const loadSshKeys = useCallback(async () => {
    setLoadingKeys(true);
    try {
      const res = await apiRequest<{ keys: SshKeyItem[] }>('/api/ssh-keys');
      setSshKeys(res.keys || []);
    } catch {
      // ignore initial load error
    } finally {
      setLoadingKeys(false);
    }
  }, []);

  useEffect(() => {
    void loadSshKeys();
  }, [loadSshKeys]);

  const handleUploadSshKey = async (file: File, autoFillForm: boolean) => {
    setUploadingKey(true);
    try {
      const fd = new FormData();
      fd.append('file', file);
      const res = await apiRequest<{ ok: boolean; name: string; path: string; message?: string }>(
        '/api/ssh-keys/upload',
        {
          method: 'POST',
          body: fd,
        },
      );
      message.success(res.message || `私钥「${res.name}」上传成功`);
      await loadSshKeys();
      if (autoFillForm) {
        form.setFieldValue('ssh_key_path', res.path);
      }
    } catch (e) {
      message.error(e instanceof Error ? e.message : '私钥上传失败');
    } finally {
      setUploadingKey(false);
    }
  };

  const handleDeleteSshKey = async (name: string) => {
    try {
      const res = await apiRequest<{ ok: boolean; message?: string }>(
        `/api/ssh-keys/${encodeURIComponent(name)}`,
        { method: 'DELETE' },
      );
      message.success(res.message || '私钥已删除');
      await loadSshKeys();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '删除私钥失败');
    }
  };

  const openCreate = () => {
    setEditing(null);
    form.resetFields();
    form.setFieldsValue({ type: 'local_path', enabled: true, port: 22, user: 'root', exclude_text: '' });
    void loadSshKeys();
    setModalOpen(true);
  };

  const openEdit = (record: BackupTask) => {
    setEditing(record);
    form.setFieldsValue({
      ...record,
      exclude_text: (record.exclude_patterns || []).join(', '),
    });
    void loadSshKeys();
    setModalOpen(true);
  };

  const handleTestTask = async (record: BackupTask) => {
    setTestingId(record.id);
    const hide = message.loading(`正在测试任务「${record.name}」...`, 0);
    const pollTimer = window.setInterval(() => {
      onRefresh();
    }, 800);
    window.setTimeout(() => onRefresh(), 150);
    try {
      const res = await apiRequest<{ ok: boolean; result: TaskResult }>(`/api/tasks/${record.id}/test`, {
        method: 'POST',
      });
      hide();
      if (res.ok) {
        message.success(`测试成功 (${res.result.duration_ms}ms)：${res.result.message}`);
      } else {
        message.error(`测试失败 (${res.result.duration_ms}ms)：${res.result.message}`);
      }
      onRefresh();
    } catch (e) {
      hide();
      message.error(e instanceof Error ? e.message : '测试执行失败');
    } finally {
      window.clearInterval(pollTimer);
      setTestingId(null);
      onRefresh();
    }
  };

  const toggleEnabled = async (record: BackupTask, checked: boolean) => {
    try {
      await apiRequest(`/api/tasks/${record.id}`, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ...record, enabled: checked }),
      });
      message.success(checked ? '任务已启用' : '任务已停用');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '操作失败');
    }
  };

  const handleDelete = async (id: string) => {
    try {
      await apiRequest(`/api/tasks/${id}`, { method: 'DELETE' });
      message.success('任务已删除');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '删除失败');
    }
  };

  const handleSave = async () => {
    const values = await form.validateFields();
    setSaving(true);
    try {
      const payload: Record<string, unknown> = {
        name: values.name,
        enabled: !!values.enabled,
        type: values.type,
        output_name: values.output_name,
      };
      if (values.type === 'local_path') {
        payload.source_path = values.source_path || '';
        const rawExclude = String(values.exclude_text || '');
        payload.exclude_patterns = rawExclude
          .split(/[,\n]/)
          .map((s) => s.trim())
          .filter(Boolean);
      } else if (values.type === 'remote_scp') {
        payload.host = values.host || '';
        payload.port = Number(values.port) || 22;
        payload.user = values.user || 'root';
        payload.ssh_key_path = values.ssh_key_path || '';
        payload.remote_path = values.remote_path || '';
      } else {
        payload.command = values.command || '';
      }

      if (editing) {
        await apiRequest(`/api/tasks/${editing.id}`, {
          method: 'PUT',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        });
        message.success('任务已更新');
      } else {
        await apiRequest('/api/tasks', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(payload),
        });
        message.success('任务已创建');
      }
      setModalOpen(false);
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '保存失败');
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <Card
        className="scifi-card"
        title="备份任务管理"
        extra={
          <Space>
            <Button
              icon={<KeyOutlined />}
              onClick={() => {
                void loadSshKeys();
                setKeyManagerOpen(true);
              }}
            >
              SSH 私钥管理
            </Button>
            <Button type="primary" icon={<PlusOutlined />} onClick={openCreate}>
              新增任务
            </Button>
          </Space>
        }
      >
        {activeBackup && (
          <div style={{ marginBottom: 16 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 12, flexWrap: 'wrap', marginBottom: 4 }}>
              <Typography.Text className="mono">
                {activeBackup.task_name}
                {activeBackup.total_tasks > 1
                  ? ` (${activeBackup.current_task_index}/${activeBackup.total_tasks})`
                  : ''}
              </Typography.Text>
              <Typography.Text type="secondary" style={{ fontSize: 12 }}>
                {activeBackup.message}
              </Typography.Text>
            </div>
            <Progress percent={activeBackup.percent} status="active" />
          </div>
        )}
        <Table<BackupTask>
          rowKey="id"
          dataSource={tasks}
          pagination={false}
          scroll={{ x: 760 }}
          columns={[
            {
              title: '启用',
              dataIndex: 'enabled',
              width: 80,
              render: (v: boolean, r) => (
                <Switch size="small" checked={v} onChange={(c) => toggleEnabled(r, c)} />
              ),
            },
            { title: '任务名称', dataIndex: 'name', width: 200 },
            {
              title: '类型',
              dataIndex: 'type',
              width: 120,
              render: (v: string) =>
                v === 'local_path' ? (
                  <Tag color="cyan">本地路径</Tag>
                ) : v === 'remote_scp' ? (
                  <Tag color="blue">远程 SCP</Tag>
                ) : (
                  <Tag color="purple">自定义命令</Tag>
                ),
            },
            {
              title: '配置详情',
              render: (_, r) => {
                const excludeHint =
                  r.type === 'local_path' && r.exclude_patterns && r.exclude_patterns.length > 0
                    ? ` [排除: ${r.exclude_patterns.join(', ')}]`
                    : '';
                const detail =
                  r.type === 'local_path'
                    ? `${r.source_path} → ${r.output_name}${excludeHint}`
                    : r.type === 'remote_scp'
                      ? `${r.user}@${r.host}:${r.port} ${r.remote_path} → ${r.output_name}`
                      : `${r.command} → ${r.output_name}`;
                return <span className="mono">{detail}</span>;
              },
            },
            {
              title: '操作',
              width: 210,
              render: (_, r) => (
                <Space>
                  <Button
                    size="small"
                    icon={<ExperimentOutlined />}
                    loading={testingId === r.id}
                    onClick={() => void handleTestTask(r)}
                  >
                    测试
                  </Button>
                  <Button size="small" icon={<EditOutlined />} onClick={() => openEdit(r)}>
                    编辑
                  </Button>
                  <Popconfirm title="确认删除此备份任务？" onConfirm={() => handleDelete(r.id)}>
                    <Button size="small" danger icon={<DeleteOutlined />} />
                  </Popconfirm>
                </Space>
              ),
            },
          ]}
        />
      </Card>

      <Modal
        open={modalOpen}
        title={editing ? '编辑备份任务' : '新增备份任务'}
        onCancel={() => setModalOpen(false)}
        onOk={handleSave}
        confirmLoading={saving}
        destroyOnClose
        width={600}
      >
        <Form form={form} layout="vertical">
          <Form.Item name="name" label="任务名称" rules={[{ required: true, message: '请输入任务名称' }]}>
            <Input placeholder="例如：打包 docker-compose 目录" />
          </Form.Item>
          <Form.Item name="type" label="任务类型" rules={[{ required: true }]}>
            <Select
              options={[
                { value: 'local_path', label: '本地目录/文件（目录自动打包 .tar.gz）' },
                { value: 'remote_scp', label: '远程服务器 SCP 拉取' },
                { value: 'shell_command', label: '自定义命令输出（如 crontab -l）' },
              ]}
            />
          </Form.Item>
          <Form.Item name="output_name" label="输出文件名（保存至备份目录内）" rules={[{ required: true, message: '请输入输出文件名' }]}>
            <Input placeholder="例如：docker-compose.tar.gz 或 crontab.txt" />
          </Form.Item>

          {taskType === 'local_path' && (
            <>
              <Form.Item name="source_path" label="本地源目录或文件路径" rules={[{ required: true, message: '请输入源路径' }]}>
                <Input placeholder="例如：/docker-compose 或 /usr/local/etc/xray/config.json" />
              </Form.Item>
              <Form.Item
                name="exclude_text"
                label="排除规则（可选，逗号或换行分隔，支持目录名、多级路径、*.log、**/xxx）"
              >
                <Input placeholder="例如：*.log, log, dep_cache, node_modules, qinglong/ql/repo" />
              </Form.Item>
            </>
          )}

          {taskType === 'remote_scp' && (
            <>
              <Row gutter={12}>
                <Col xs={24} sm={12}>
                  <Form.Item name="host" label="远程主机" rules={[{ required: true, message: '请输入主机' }]}>
                    <Input placeholder="hb.yskm.de" />
                  </Form.Item>
                </Col>
                <Col xs={12} sm={6}>
                  <Form.Item name="port" label="SSH 端口">
                    <InputNumber min={1} max={65535} style={{ width: '100%' }} />
                  </Form.Item>
                </Col>
                <Col xs={12} sm={6}>
                  <Form.Item name="user" label="用户名">
                    <Input placeholder="root" />
                  </Form.Item>
                </Col>
              </Row>
              <Form.Item
                label="SSH 私钥路径（可选，可直接上传或选择已上传私钥）"
                style={{ marginBottom: 16 }}
              >
                <Space direction="vertical" style={{ width: '100%' }} size={8}>
                  <Form.Item name="ssh_key_path" noStyle>
                    <Input placeholder="/root/.ssh/id_ed25519 或点击下方上传私钥" />
                  </Form.Item>
                  <Space wrap>
                    <Button
                      size="small"
                      icon={<UploadOutlined />}
                      loading={uploadingKey}
                      onClick={() => fileInputRef.current?.click()}
                    >
                      上传私钥文件
                    </Button>
                    <Select
                      size="small"
                      allowClear
                      placeholder="选用已上传私钥"
                      style={{ minWidth: 200 }}
                      loading={loadingKeys}
                      value={
                        sshKeys.some((k) => k.path === sshKeyPath) ? sshKeyPath : undefined
                      }
                      options={sshKeys.map((k) => ({
                        value: k.path,
                        label: `${k.name} (${formatBytes(k.size)})`,
                      }))}
                      onChange={(val) => {
                        if (val) {
                          form.setFieldValue('ssh_key_path', val);
                        }
                      }}
                    />
                  </Space>
                </Space>
              </Form.Item>
              <Form.Item name="remote_path" label="远程文件路径" rules={[{ required: true }]}>
                <Input placeholder="/etc/xray-panel/panel.db" />
              </Form.Item>
            </>
          )}

          {taskType === 'shell_command' && (
            <Form.Item name="command" label="Shell 命令" rules={[{ required: true, message: '请输入命令' }]}>
              <Input placeholder="例如：crontab -l" />
            </Form.Item>
          )}

          <Form.Item name="enabled" label="启用此任务" valuePropName="checked">
            <Switch />
          </Form.Item>
        </Form>
      </Modal>

      <input
        ref={fileInputRef}
        type="file"
        style={{ display: 'none' }}
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = '';
          if (file) {
            void handleUploadSshKey(file, modalOpen);
          }
        }}
      />

      <Modal
        open={keyManagerOpen}
        title="SSH 私钥管理"
        onCancel={() => setKeyManagerOpen(false)}
        footer={null}
        width={680}
      >
        <Space direction="vertical" style={{ width: '100%' }} size={12}>
          <Space style={{ justifyContent: 'space-between', width: '100%' }} wrap>
            <Typography.Text type="secondary">
              上传的私钥会自动统一换行符并设置 600 权限，保存在数据目录的 ssh_keys 文件夹下。
            </Typography.Text>
            <Button
              type="primary"
              size="small"
              icon={<UploadOutlined />}
              loading={uploadingKey}
              onClick={() => fileInputRef.current?.click()}
            >
              上传新私钥
            </Button>
          </Space>
          <Table<SshKeyItem>
            rowKey="name"
            size="small"
            loading={loadingKeys}
            dataSource={sshKeys}
            pagination={false}
            locale={{ emptyText: '暂无已上传的 SSH 私钥' }}
            columns={[
              { title: '文件名', dataIndex: 'name', width: 150 },
              {
                title: '服务器路径',
                dataIndex: 'path',
                render: (v: string) => (
                  <Typography.Text code copyable={{ text: v }}>
                    {v}
                  </Typography.Text>
                ),
              },
              {
                title: '大小',
                dataIndex: 'size',
                width: 90,
                render: (v: number) => formatBytes(v),
              },
              { title: '上传时间', dataIndex: 'modified', width: 160 },
              {
                title: '操作',
                width: 80,
                render: (_, r) => (
                  <Popconfirm
                    title={`确认删除私钥「${r.name}」？`}
                    onConfirm={() => void handleDeleteSshKey(r.name)}
                  >
                    <Button size="small" danger icon={<DeleteOutlined />} />
                  </Popconfirm>
                ),
              },
            ]}
          />
        </Space>
      </Modal>
    </>
  );
}
