import { useState } from 'react';
import {
  App,
  Button,
  Card,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Select,
  Space,
  Switch,
  Table,
  Tag,
} from 'antd';
import { DeleteOutlined, EditOutlined, PlusOutlined } from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { BackupTask } from '../types';

interface Props {
  tasks: BackupTask[];
  onRefresh: () => void;
}

export default function TasksPage({ tasks, onRefresh }: Props) {
  const { message } = App.useApp();
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<BackupTask | null>(null);
  const [saving, setSaving] = useState(false);
  const [form] = Form.useForm();
  const taskType = Form.useWatch('type', form) || 'local_path';

  const openCreate = () => {
    setEditing(null);
    form.resetFields();
    form.setFieldsValue({ type: 'local_path', enabled: true, port: 22, user: 'root' });
    setModalOpen(true);
  };

  const openEdit = (record: BackupTask) => {
    setEditing(record);
    form.setFieldsValue(record);
    setModalOpen(true);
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
          <Button type="primary" icon={<PlusOutlined />} onClick={openCreate}>
            新增任务
          </Button>
        }
      >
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
                const detail =
                  r.type === 'local_path'
                    ? `${r.source_path} → ${r.output_name}`
                    : r.type === 'remote_scp'
                      ? `${r.user}@${r.host}:${r.port} ${r.remote_path} → ${r.output_name}`
                      : `${r.command} → ${r.output_name}`;
                return <span className="mono">{detail}</span>;
              },
            },
            {
              title: '操作',
              width: 150,
              render: (_, r) => (
                <Space>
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
            <Form.Item name="source_path" label="本地源目录或文件路径" rules={[{ required: true, message: '请输入源路径' }]}>
              <Input placeholder="例如：/docker-compose 或 /usr/local/etc/xray/config.json" />
            </Form.Item>
          )}

          {taskType === 'remote_scp' && (
            <>
              <Space style={{ width: '100%' }} size={12} align="start">
                <Form.Item name="host" label="远程主机" rules={[{ required: true }]} style={{ flex: 2 }}>
                  <Input placeholder="hb.yskm.de" />
                </Form.Item>
                <Form.Item name="port" label="SSH 端口" style={{ width: 110 }}>
                  <InputNumber min={1} max={65535} style={{ width: '100%' }} />
                </Form.Item>
                <Form.Item name="user" label="用户名" style={{ width: 120 }}>
                  <Input placeholder="root" />
                </Form.Item>
              </Space>
              <Form.Item name="ssh_key_path" label="SSH 私钥路径（可选）">
                <Input placeholder="/root/.ssh/id_rsa" />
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
    </>
  );
}
