import { useEffect, useState } from 'react';
import { App, Button, Card, Col, Form, Input, Row, Space, Switch, Tag } from 'antd';
import { BellOutlined, SaveOutlined, SendOutlined } from '@ant-design/icons';
import { apiRequest } from '../api/client';
import type { DashboardData } from '../types';

interface Props {
  data: DashboardData;
  onRefresh: () => void;
}

const CRON_PRESETS = [
  { label: '每天 03:00', expr: '0 3 * * *' },
  { label: '每周日 04:00', expr: '0 4 * * 0' },
  { label: '每 6 小时', expr: '0 */6 * * *' },
  { label: '每月 1 号 02:30', expr: '30 2 1 * *' },
];

export default function SchedulePage({ data, onRefresh }: Props) {
  const { message } = App.useApp();
  const [schedForm] = Form.useForm();
  const [wechatForm] = Form.useForm();
  const [savingSched, setSavingSched] = useState(false);
  const [savingWechat, setSavingWechat] = useState(false);
  const [testingWechat, setTestingWechat] = useState(false);

  useEffect(() => {
    schedForm.setFieldsValue({
      backup_dir: data.backup_dir,
      cron_expr: data.schedule.cron_expr,
      enabled: data.schedule.enabled,
      auto_upload_baidu: data.schedule.auto_upload_baidu,
      delete_after_upload: data.schedule.delete_after_upload ?? true,
    });
    wechatForm.setFieldsValue({
      enabled: data.wechat.enabled,
      webhook_url: data.wechat.webhook_url,
    });
  }, [data, schedForm, wechatForm]);

  const saveSchedule = async (values: Record<string, unknown>) => {
    setSavingSched(true);
    try {
      const res = await apiRequest<{ next_run?: string }>('/api/settings/schedule', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success('定时设置已保存' + (res.next_run ? `，下次执行：${res.next_run}` : ''));
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '保存失败');
    } finally {
      setSavingSched(false);
    }
  };

  const saveWechat = async (values: Record<string, unknown>) => {
    setSavingWechat(true);
    try {
      await apiRequest('/api/settings/wechat', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(values),
      });
      message.success('企业微信配置已保存');
      onRefresh();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '保存失败');
    } finally {
      setSavingWechat(false);
    }
  };

  const testWechat = async () => {
    setTestingWechat(true);
    try {
      const res = await apiRequest<{ message?: string }>('/api/settings/wechat/test', { method: 'POST' });
      message.success(res.message || '测试通知已发送');
    } catch (e) {
      message.error(e instanceof Error ? e.message : '发送失败');
    } finally {
      setTestingWechat(false);
    }
  };

  return (
    <Row gutter={[16, 16]} className="equal-height-row">
      <Col xs={24} lg={12}>
        <Card className="scifi-card" title="定时备份与目录设置">
          <Form form={schedForm} layout="vertical" onFinish={saveSchedule}>
            <Form.Item name="backup_dir" label="本地备份输出目录" rules={[{ required: true }]}>
              <Input placeholder="/backup" />
            </Form.Item>
            <Form.Item
              name="cron_expr"
              label="Cron 定时表达式（支持 5 位：分 时 日 月 周）"
              rules={[{ required: true }]}
            >
              <Input placeholder="0 3 * * *" />
            </Form.Item>
            <Space wrap style={{ marginBottom: 16 }}>
              {CRON_PRESETS.map((p) => (
                <Tag
                  key={p.expr}
                  color="cyan"
                  style={{ cursor: 'pointer' }}
                  onClick={() => schedForm.setFieldValue('cron_expr', p.expr)}
                >
                  {p.label} ({p.expr})
                </Tag>
              ))}
            </Space>
            <Form.Item name="enabled" label="启用自动定时备份" valuePropName="checked">
              <Switch />
            </Form.Item>
            <Form.Item name="auto_upload_baidu" label="备份完成后自动上传百度网盘" valuePropName="checked">
              <Switch />
            </Form.Item>
            <Form.Item
              name="delete_after_upload"
              label="上传百度网盘成功后自动删除本地备份文件（失败文件会保留）"
              valuePropName="checked"
            >
              <Switch />
            </Form.Item>
            <Button type="primary" htmlType="submit" icon={<SaveOutlined />} loading={savingSched}>
              保存定时设置
            </Button>
          </Form>
        </Card>
      </Col>

      <Col xs={24} lg={12}>
        <Card className="scifi-card" title={<Space><BellOutlined /><span>企业微信机器人通知</span></Space>}>
          <Form form={wechatForm} layout="vertical" onFinish={saveWechat}>
            <Form.Item name="enabled" label="启用企业微信通知" valuePropName="checked">
              <Switch />
            </Form.Item>
            <Form.Item name="webhook_url" label="Webhook URL">
              <Input placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..." />
            </Form.Item>
            <Space wrap>
              <Button type="primary" htmlType="submit" icon={<SaveOutlined />} loading={savingWechat}>
                保存通知配置
              </Button>
              <Button icon={<SendOutlined />} loading={testingWechat} onClick={testWechat}>
                发送测试消息
              </Button>
            </Space>
          </Form>
        </Card>
      </Col>
    </Row>
  );
}
