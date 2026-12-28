import { useCallback, useEffect, useRef, useState } from 'react';
import { App, Button, Card, Input, Select, Space, Switch, Typography } from 'antd';
import { ClearOutlined, ReloadOutlined, SaveOutlined } from '@ant-design/icons';
import { apiRequest } from '../api/client';

interface Props {
  initialLevel: string;
  active: boolean;
}

export default function LogsPage({ initialLevel, active }: Props) {
  const { message } = App.useApp();
  const [level, setLevel] = useState(initialLevel || 'info');
  const [filterLevel, setFilterLevel] = useState('ALL');
  const [keyword, setKeyword] = useState('');
  const [limit, setLimit] = useState(200);
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [lines, setLines] = useState<string[]>([]);
  const [savingLevel, setSavingLevel] = useState(false);
  const terminalRef = useRef<HTMLDivElement>(null);

  const loadLogs = useCallback(async () => {
    try {
      const qs = new URLSearchParams({
        limit: String(limit),
        keyword: keyword.trim(),
        level: filterLevel,
      });
      const res = await apiRequest<{ level: string; lines: string[] }>(`/api/system/logs?${qs}`);
      setLines(res.lines || []);
      if (res.level) setLevel(res.level);
      requestAnimationFrame(() => {
        const el = terminalRef.current;
        if (el) {
          const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
          if (nearBottom) el.scrollTop = el.scrollHeight;
        }
      });
    } catch (e) {
      if (e instanceof Error && e.message !== '未登录或会话已过期') {
        message.error(e.message);
      }
    }
  }, [limit, keyword, filterLevel]);

  useEffect(() => {
    if (active) {
      void loadLogs();
    }
  }, [active, loadLogs]);

  useEffect(() => {
    if (!active || !autoRefresh) return;
    const t = setInterval(() => {
      void loadLogs();
    }, 3000);
    return () => clearInterval(t);
  }, [active, autoRefresh, loadLogs]);

  const handleSaveLevel = async () => {
    setSavingLevel(true);
    try {
      const res = await apiRequest<{ message?: string }>('/api/system/logs/level', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ level }),
      });
      message.success(res.message || '日志级别已更新');
      void loadLogs();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '设置失败');
    } finally {
      setSavingLevel(false);
    }
  };

  const handleClear = async () => {
    try {
      await apiRequest('/api/system/logs/clear', { method: 'POST' });
      setLines([]);
      message.success('日志缓冲已清空');
    } catch (e) {
      message.error(e instanceof Error ? e.message : '清空失败');
    }
  };

  const lineColor = (line: string) => {
    if (line.includes(' ERROR ')) return '#f87171';
    if (line.includes(' WARN ')) return '#fbbf24';
    if (line.includes(' INFO ')) return '#38bdf8';
    return '#94a3b8';
  };

  return (
    <Card
      className="scifi-card"
      title="实时运行日志"
      extra={
        <Space wrap>
          <span>日志级别：</span>
          <Select
            size="small"
            value={level}
            onChange={setLevel}
            style={{ width: 96 }}
            options={['error', 'warn', 'info', 'debug', 'trace'].map((l) => ({
              value: l,
              label: l.toUpperCase(),
            }))}
          />
          <Button size="small" type="primary" icon={<SaveOutlined />} loading={savingLevel} onClick={handleSaveLevel}>
            即时生效
          </Button>
          <Button
            size="small"
            icon={<ReloadOutlined />}
            onClick={() => {
              void loadLogs();
              message.success('日志已刷新');
            }}
          >
            刷新
          </Button>
          <Button size="small" danger icon={<ClearOutlined />} onClick={handleClear}>
            清空
          </Button>
        </Space>
      }
    >
      <Space wrap style={{ marginBottom: 12, width: '100%' }}>
        <Input.Search
          placeholder="关键词过滤..."
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
          onSearch={() => void loadLogs()}
          style={{ width: 240 }}
          allowClear
        />
        <Select
          value={filterLevel}
          onChange={setFilterLevel}
          style={{ width: 120 }}
          options={[
            { value: 'ALL', label: '全部级别' },
            { value: 'ERROR', label: '仅 ERROR' },
            { value: 'WARN', label: '仅 WARN' },
            { value: 'INFO', label: '仅 INFO' },
            { value: 'DEBUG', label: '仅 DEBUG' },
            { value: 'TRACE', label: '仅 TRACE' },
          ]}
        />
        <Select
          value={limit}
          onChange={setLimit}
          style={{ width: 130 }}
          options={[
            { value: 100, label: '最近 100 条' },
            { value: 200, label: '最近 200 条' },
            { value: 500, label: '最近 500 条' },
            { value: 1000, label: '最近 1000 条' },
          ]}
        />
        <Space>
          <Switch size="small" checked={autoRefresh} onChange={setAutoRefresh} />
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            每 3 秒自动刷新
          </Typography.Text>
        </Space>
      </Space>

      <div ref={terminalRef} className="log-terminal">
        {lines.length === 0 ? (
          <Typography.Text type="secondary">暂无匹配的日志记录</Typography.Text>
        ) : (
          lines.map((l, idx) => (
            <div key={idx} style={{ color: lineColor(l) }}>
              {l}
            </div>
          ))
        )}
      </div>
    </Card>
  );
}
