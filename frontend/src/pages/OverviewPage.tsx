import { useState } from 'react';
import { App, Button, Card, Col, Collapse, Popconfirm, Progress, Row, Space, Table, Tag, Typography } from 'antd';
import {
  CloudUploadOutlined,
  DeleteOutlined,
  DownloadOutlined,
  PlayCircleOutlined,
  ReloadOutlined,
  ScheduleOutlined,
  FolderOpenOutlined,
  CloudOutlined,
  CheckCircleOutlined,
  CloseCircleOutlined,
  StopOutlined,
  SyncOutlined,
} from '@ant-design/icons';
import { apiRequest, formatBytes } from '../api/client';
import type { DashboardData, RunRecord } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
}

export default function OverviewPage({ data, onRefresh }: Props) {
  const { message } = App.useApp();
  const [busyBtn, setBusyBtn] = useState<string | null>(null);

  const triggerBackup = async (uploadBaidu: boolean) => {
    const key = uploadBaidu ? 'backup_upload' : 'backup_only';
    setBusyBtn(key);
    try {
      await apiRequest('/api/run/backup', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ upload_baidu: uploadBaidu }),
      });
      message.success('已启动备份任务，正在后台执行...');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '启动失败');
    } finally {
      setBusyBtn(null);
    }
  };

  const triggerUploadDir = async () => {
    setBusyBtn('upload_dir');
    try {
      await apiRequest('/api/run/upload-backup-dir', { method: 'POST' });
      message.success('已启动百度网盘目录上传任务...');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '启动失败');
    } finally {
      setBusyBtn(null);
    }
  };

  const handleCancelJob = async () => {
    setBusyBtn('cancel_job');
    try {
      const res = await apiRequest<{ message?: string }>('/api/run/cancel', { method: 'POST' });
      message.warning(res.message || '已发送终止信号，任务正在停止...');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '终止任务失败');
    } finally {
      setBusyBtn(null);
    }
  };

  const handleManualRefresh = () => {
    onRefresh();
    message.success('已刷新面板状态');
  };

  const handleDeleteLocalFile = async (name: string) => {
    try {
      const res = await apiRequest<{ message?: string }>(
        `/api/backup-files/${encodeURIComponent(name)}`,
        { method: 'DELETE' },
      );
      message.success(res.message || `已删除 ${name}`);
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '删除失败');
    }
  };

  const enabledTasks = data.tasks.filter((t) => t.enabled).length;
  const bs = data.baidu_status;

  const statusTag = (st: string) => {
    if (st === 'success') return <Tag icon={<CheckCircleOutlined />} color="success">成功</Tag>;
    if (st === 'running') return <Tag icon={<SyncOutlined spin />} color="processing">运行中</Tag>;
    if (st === 'cancelled') return <Tag icon={<StopOutlined />} color="orange">已终止</Tag>;
    if (st === 'partial_failed') return <Tag color="warning">部分失败</Tag>;
    return <Tag icon={<CloseCircleOutlined />} color="error">失败</Tag>;
  };

  const triggerLabel: Record<string, string> = {
    schedule: '定时触发',
    manual: '手动触发',
    upload_only: '仅上传网盘',
  };

  return (
    <div className="page-stack">
      <Row gutter={[16, 16]} className="equal-height-row">
        <Col xs={24} sm={12} lg={8}>
          <Card className="scifi-card">
            <div className="kpi-header">
              <span className="kpi-label">定时备份调度</span>
              <span className="kpi-icon-pill"><ScheduleOutlined /></span>
            </div>
            <div className="kpi-value">
              {data.schedule.enabled ? data.schedule.cron_expr : '未启用'}
            </div>
            <Typography.Text type="secondary" ellipsis={{ tooltip: true }} className="kpi-meta" style={{ display: 'block' }}>
              下次执行：{data.next_run || '未计划'}
            </Typography.Text>
          </Card>
        </Col>
        <Col xs={24} sm={12} lg={8}>
          <Card className="scifi-card">
            <div className="kpi-header">
              <span className="kpi-label">已启用备份任务</span>
              <span className="kpi-icon-pill"><FolderOpenOutlined /></span>
            </div>
            <div className="kpi-value">
              {enabledTasks} / {data.tasks.length}
            </div>
            <Typography.Text type="secondary" className="mono kpi-meta" ellipsis={{ tooltip: true }} style={{ display: 'block' }}>
              目录：{data.backup_dir}
            </Typography.Text>
          </Card>
        </Col>
        <Col xs={24} sm={24} lg={8}>
          <Card className="scifi-card">
            <div className="kpi-header">
              <span className="kpi-label">百度网盘授权</span>
              <span className="kpi-icon-pill"><CloudOutlined /></span>
            </div>
            <div className="kpi-value">
              {bs.authorized ? (bs.expired ? '待自动刷新' : '已授权') : '未授权'}
            </div>
            <Typography.Text type="secondary" ellipsis={{ tooltip: true }} className="kpi-meta" style={{ display: 'block' }}>
              {bs.authorized
                ? `剩余约 ${Math.floor(bs.remaining_seconds / 86400)} 天 ${Math.floor((bs.remaining_seconds % 86400) / 3600)} 小时`
                : '请前往【百度网盘】完成 OAuth 授权'}
            </Typography.Text>
          </Card>
        </Col>
      </Row>

      <Card
        className="scifi-card"
        title="快捷操作"
        extra={
          <Button icon={<ReloadOutlined />} size="small" onClick={handleManualRefresh}>
            刷新状态
          </Button>
        }
      >
        <Space wrap>
          <Button
            type="primary"
            icon={<PlayCircleOutlined />}
            loading={busyBtn === 'backup_upload'}
            disabled={data.is_running || busyBtn !== null}
            onClick={() => triggerBackup(true)}
          >
            立即备份并上传网盘
          </Button>
          <Button
            icon={<PlayCircleOutlined />}
            loading={busyBtn === 'backup_only'}
            disabled={data.is_running || busyBtn !== null}
            onClick={() => triggerBackup(false)}
          >
            仅执行本地/远程备份
          </Button>
          <Button
            icon={<CloudUploadOutlined />}
            loading={busyBtn === 'upload_dir'}
            disabled={data.is_running || busyBtn !== null}
            onClick={triggerUploadDir}
          >
            仅上传备份目录到网盘
          </Button>
          {data.is_running && (
            <Popconfirm
              title="确认手动终止当前正在运行的任务？"
              description="将立即中断正在执行的打包、命令或网盘上传，未完成的临时文件会被清理。"
              okText="确认终止"
              cancelText="取消"
              okButtonProps={{ danger: true }}
              onConfirm={() => void handleCancelJob()}
            >
              <Button
                danger
                type="primary"
                icon={<StopOutlined />}
                loading={busyBtn === 'cancel_job'}
              >
                终止当前任务
              </Button>
            </Popconfirm>
          )}
        </Space>
        {data.active_backup && (
          <div style={{ marginTop: 16 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', gap: 12, flexWrap: 'wrap', marginBottom: 4 }}>
              <Typography.Text className="mono">
                正在备份 ({data.active_backup.current_task_index}/{data.active_backup.total_tasks})：{data.active_backup.task_name}
              </Typography.Text>
              <Typography.Text type="secondary" style={{ fontSize: 12 }}>
                {data.active_backup.message}
              </Typography.Text>
            </div>
            <Progress percent={data.active_backup.percent} status="active" />
          </div>
        )}
        {data.active_upload && (
          <div style={{ marginTop: 16 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: 4 }}>
              <Typography.Text className="mono">
                正在上传 ({data.active_upload.current_file_index}/{data.active_upload.total_files})：{data.active_upload.file_name}
              </Typography.Text>
              <Typography.Text type="secondary" style={{ fontSize: 12 }}>
                {data.active_upload.message}
              </Typography.Text>
            </div>
            <Progress percent={data.active_upload.percent} status="active" />
          </div>
        )}
      </Card>

      <Card className="scifi-card" title={`当前备份目录文件 (${data.backup_files.length})`}>
        <Table
          size="small"
          rowKey="name"
          pagination={{ pageSize: 8, hideOnSinglePage: true }}
          dataSource={data.backup_files}
          columns={[
            { title: '文件名', dataIndex: 'name', render: (v: string) => <span className="mono">{v}</span> },
            { title: '大小', dataIndex: 'size', width: 120, render: (v: number) => formatBytes(v) },
            { title: '最后修改时间', dataIndex: 'modified', width: 180 },
            {
              title: '操作',
              width: 140,
              render: (_, r: { name: string }) => (
                <Space>
                  <Button
                    size="small"
                    icon={<DownloadOutlined />}
                    href={`/api/backup-files/${encodeURIComponent(r.name)}`}
                  >
                    下载
                  </Button>
                  <Popconfirm
                    title={`确认删除本地备份文件 ${r.name}？`}
                    onConfirm={() => void handleDeleteLocalFile(r.name)}
                  >
                    <Button size="small" danger icon={<DeleteOutlined />} />
                  </Popconfirm>
                </Space>
              ),
            },
          ]}
        />
      </Card>

      <Card className="scifi-card" title="最近执行记录">
        <Table<RunRecord>
          size="small"
          rowKey="id"
          pagination={{ pageSize: 10, hideOnSinglePage: true }}
          dataSource={data.history}
          columns={[
            {
              title: '开始时间',
              dataIndex: 'started_at',
              width: 170,
              render: (v: string) => <span className="mono">{v.replace('T', ' ').slice(0, 19)}</span>,
            },
            {
              title: '触发方式',
              dataIndex: 'trigger',
              width: 110,
              render: (v: string) => <Tag>{triggerLabel[v] || v}</Tag>,
            },
            {
              title: '状态',
              dataIndex: 'status',
              width: 105,
              render: (v: string) => statusTag(v),
            },
            {
              title: '摘要与执行明细',
              render: (_, r) => {
                const lines = [
                  ...r.task_results.map((t) => `[${t.success ? '✓' : '×'}] ${t.task_name}: ${t.message} (${t.duration_ms}ms)`),
                  ...r.upload_results.map((u) => `[网盘 ${u.success ? '✓' : '×'}] ${u.remote_path}: ${u.message}`),
                ];
                return (
                  <div>
                    <div>{r.summary}</div>
                    {lines.length > 0 && (
                      <Collapse
                        ghost
                        size="small"
                        items={[
                          {
                            key: '1',
                            label: `查看明细 (${lines.length} 项)`,
                            children: (
                              <div className="mono" style={{ whiteSpace: 'pre-wrap' }}>
                                {lines.join('\n')}
                              </div>
                            ),
                          },
                        ]}
                      />
                    )}
                  </div>
                );
              },
            },
          ]}
        />
      </Card>
    </div>
  );
}
