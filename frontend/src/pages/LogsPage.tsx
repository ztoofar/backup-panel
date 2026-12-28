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
      setLines([...(res.lines || [])].reverse());
      if (res.level) setLevel(res.level);
      requestAnimationFrame(() => {
        const el = terminalRef.current;
        if (el && el.scrollTop < 40) {
          el.scrollTop = 0;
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
      <div className="toolbar-bar">
        <Space wrap>
          <Input.Search
            placeholder="关键词过滤..."
            value={keyword}
            onChange={(e) => setKeyword(e.target.value)}
            onSearch={() => void loadLogs()}
            style={{ width: 220 }}
            allowClear
          />
          <Select
            value={filterLevel}
            onChange={setFilterLevel}
            style={{ width: 115 }}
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
            style={{ width: 125 }}
            options={[
              { value: 100, label: '最近 100 条' },
              { value: 200, label: '最近 200 条' },
              { value: 500, label: '最近 500 条' },
              { value: 1000, label: '最近 1000 条' },
            ]}
          />
          <Space size={6}>
            <Switch size="small" checked={autoRefresh} onChange={setAutoRefresh} />
            <Typography.Text type="secondary" style={{ fontSize: 12 }}>
              自动刷新
            </Typography.Text>
          </Space>
        </Space>

        <Space wrap>
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            运行级别：
          </Typography.Text>
          <Select
            size="small"
            value={level}
            onChange={setLevel}
            style={{ width: 92 }}
            options={['error', 'warn', 'info', 'debug', 'trace'].map((l) => ({
              value: l,
              label: l.toUpperCase(),
            }))}
          />
          <Button size="small" type="primary" icon={<SaveOutlined />} loading={savingLevel} onClick={handleSaveLevel}>
            即时生效
          </Button>
        </Space>
      </div>

      <div className="log-terminal-wrap">
        <div className="log-terminal-header">
          <div className="log-dots">
            <span className="log-dot" style={{ background: '#ef4444' }} />
            <span className="log-dot" style={{ background: '#f59e0b' }} />
            <span className="log-dot" style={{ background: '#22c55e' }} />
            <span style={{ marginLeft: 8 }}>backup-panel.log（最新在上方）</span>
          </div>
          <span className="tabular-nums">
            共 {lines.length} 条 · {autoRefresh ? '每 3 秒自动刷新' : '已暂停自动刷新'}
          </span>
        </div>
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
      </div>
    </Card>
  );
}
