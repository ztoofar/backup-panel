import { useCallback, useEffect, useState } from 'react';
import {
  App as AntdApp,
  Badge,
  Button,
  ConfigProvider,
  Drawer,
  Layout,
  Menu,
  Popconfirm,
  Space,
  Spin,
  Tag,
  Tooltip,
  theme as antdTheme,
} from 'antd';
import {
  BulbOutlined,
  CloudServerOutlined,
  CloudUploadOutlined,
  DashboardOutlined,
  FileTextOutlined,
  FolderOutlined,
  LogoutOutlined,
  MenuFoldOutlined,
  MenuOutlined,
  MenuUnfoldOutlined,
  ScheduleOutlined,
  SettingOutlined,
  StopOutlined,
} from '@ant-design/icons';
import { ApiError, apiRequest } from './api/client';
import type { DashboardData, ThemeMode } from './types';
import LoginPage from './pages/LoginPage';
import OverviewPage from './pages/OverviewPage';
import TasksPage from './pages/TasksPage';
import SchedulePage from './pages/SchedulePage';
import BaiduPage from './pages/BaiduPage';
import LogsPage from './pages/LogsPage';
import SystemPage from './pages/SystemPage';

const { Sider, Content } = Layout;

type NavKey = 'overview' | 'tasks' | 'schedule' | 'baidu' | 'logs' | 'system';

const THEME_ORDER: ThemeMode[] = ['dark', 'ultra-dark', 'light'];

function TopbarCancelButton({ onDone }: { onDone: () => void }) {
  const { message } = AntdApp.useApp();
  const [cancelling, setCancelling] = useState(false);

  const handleCancel = async () => {
    setCancelling(true);
    try {
      const res = await apiRequest<{ message?: string }>('/api/run/cancel', { method: 'POST' });
      message.warning(res.message || '已发送终止信号，任务正在停止...');
      onDone();
    } catch (e) {
      message.error(e instanceof Error ? e.message : '终止任务失败');
    } finally {
      setCancelling(false);
    }
  };

  return (
    <Popconfirm
      title="确认手动终止当前正在运行的任务？"
      okText="确认终止"
      cancelText="取消"
      okButtonProps={{ danger: true }}
      onConfirm={() => void handleCancel()}
    >
      <Button size="small" danger icon={<StopOutlined />} loading={cancelling}>
        终止任务
      </Button>
    </Popconfirm>
  );
}

export default function App() {
  const [themeMode, setThemeMode] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem('panel_theme') as ThemeMode | null;
    return saved && THEME_ORDER.includes(saved) ? saved : 'dark';
  });
  const [checkingAuth, setCheckingAuth] = useState(true);
  const [authenticated, setAuthenticated] = useState(false);
  const [username, setUsername] = useState('admin');
  const [data, setData] = useState<DashboardData | null>(null);
  const [activeKey, setActiveKey] = useState<NavKey>('overview');
  const [collapsed, setCollapsed] = useState(false);
  const [drawerOpen, setDrawerOpen] = useState(false);

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', themeMode);
    localStorage.setItem('panel_theme', themeMode);
  }, [themeMode]);

  const cycleTheme = () => {
    setThemeMode((prev) => THEME_ORDER[(THEME_ORDER.indexOf(prev) + 1) % THEME_ORDER.length]);
  };

  const loadDashboard = useCallback(async () => {
    try {
      const d = await apiRequest<DashboardData>('/api/dashboard');
      setData(d);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        setAuthenticated(false);
        setData(null);
      }
    }
  }, []);

  const checkAuth = useCallback(async () => {
    setCheckingAuth(true);
    try {
      const res = await apiRequest<{ authenticated: boolean; username?: string }>('/api/auth/me');
      setAuthenticated(res.authenticated);
      if (res.username) setUsername(res.username);
      if (res.authenticated) {
        await loadDashboard();
      }
    } catch {
      setAuthenticated(false);
    } finally {
      setCheckingAuth(false);
    }
  }, [loadDashboard]);

  useEffect(() => {
    void checkAuth();
  }, [checkAuth]);

  // 任务或单任务测试运行时每 1 秒自动刷新状态与实时进度
  const hasActiveJob = Boolean(data?.is_running || data?.active_backup || data?.active_upload);
  useEffect(() => {
    if (!authenticated || !hasActiveJob) return;
    const t = setInterval(() => {
      void loadDashboard();
    }, 1000);
    return () => clearInterval(t);
  }, [authenticated, hasActiveJob, loadDashboard]);

  const handleLogout = async () => {
    await fetch('/api/auth/logout', { method: 'POST', credentials: 'include' }).catch(() => {});
    setAuthenticated(false);
    setData(null);
  };

  const isDark = themeMode !== 'light';
  const primaryColor = isDark ? '#22d3ee' : '#0891b2';

  const menuItems = [
    { key: 'overview', icon: <DashboardOutlined />, label: '系统概览', sub: '运行状态、快捷备份与执行历史' },
    { key: 'tasks', icon: <FolderOutlined />, label: '备份任务', sub: '本地打包、远程 SCP 与自定义命令' },
    { key: 'schedule', icon: <ScheduleOutlined />, label: '定时与通知', sub: 'Cron 自动调度与企业微信推送' },
    { key: 'baidu', icon: <CloudUploadOutlined />, label: '百度网盘', sub: 'OAuth 授权、零落盘直传与网盘浏览' },
    { key: 'logs', icon: <FileTextOutlined />, label: '运行日志', sub: '实时日志流与动态日志级别切换' },
    { key: 'system', icon: <SettingOutlined />, label: '系统与更新', sub: '端口配置、代理热更新、迁移与安全' },
  ];

  const activeNav = menuItems.find((i) => i.key === activeKey) || menuItems[0];
  const themeLabel = themeMode === 'light' ? '亮色' : themeMode === 'dark' ? '深色' : '极黑';

  return (
    <ConfigProvider
      theme={{
        algorithm: isDark ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
        token: {
          colorPrimary: primaryColor,
          borderRadius: 8,
          fontFamily:
            "'Inter', -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, 'PingFang SC', 'Microsoft YaHei', sans-serif",
          colorBgContainer:
            themeMode === 'ultra-dark' ? '#070d18' : themeMode === 'dark' ? '#0d1728' : '#ffffff',
        },
        components: {
          Table: {
            headerBg: isDark ? 'rgba(148, 163, 184, 0.06)' : 'rgba(15, 23, 42, 0.03)',
            cellPaddingBlockSM: 10,
          },
          Button: {
            controlHeight: 34,
          },
          Input: {
            controlHeight: 34,
          },
          Select: {
            controlHeight: 34,
          },
        },
      }}
    >
      <AntdApp>
      {checkingAuth ? (
        <div className="panel-shell login-shell">
          <Spin size="large" />
        </div>
      ) : !authenticated ? (
        <LoginPage theme={themeMode} onCycleTheme={cycleTheme} onSuccess={() => void checkAuth()} />
      ) : (
        <div className="panel-shell">
          <Layout style={{ minHeight: '100vh' }}>
            <Sider
              width={232}
              collapsedWidth={68}
              collapsible
              trigger={null}
              collapsed={collapsed}
              className="panel-sider desktop-sider"
            >
              <div className="sider-brand">
                <div className="sider-logo">
                  <span className="sider-logo-icon">
                    <CloudServerOutlined />
                  </span>
                  {!collapsed && <span>Backup Panel</span>}
                </div>
                {!collapsed && (
                  <Tooltip title={`切换主题（当前：${themeLabel}）`}>
                    <Button type="text" size="small" icon={<BulbOutlined />} onClick={cycleTheme} />
                  </Tooltip>
                )}
              </div>

              <div className="sider-nav">
                <Menu
                  mode="inline"
                  selectedKeys={[activeKey]}
                  items={menuItems.map(({ key, icon, label }) => ({ key, icon, label }))}
                  onClick={({ key }) => setActiveKey(key as NavKey)}
                />
              </div>

              <div className="sider-footer">
                {!collapsed && (
                  <Space size={6}>
                    <Tag color="cyan" style={{ margin: 0 }}>
                      v{data?.version || '-'}
                    </Tag>
                    <Badge status={data?.is_running ? 'processing' : 'success'} />
                  </Space>
                )}
                <Space size={4}>
                  <Tooltip title={collapsed ? '展开侧栏' : '收起侧栏'}>
                    <Button
                      type="text"
                      size="small"
                      icon={collapsed ? <MenuUnfoldOutlined /> : <MenuFoldOutlined />}
                      onClick={() => setCollapsed((c) => !c)}
                    />
                  </Tooltip>
                  {!collapsed && (
                    <Tooltip title={`退出登录 (${username})`}>
                      <Button type="text" size="small" danger icon={<LogoutOutlined />} onClick={handleLogout} />
                    </Tooltip>
                  )}
                </Space>
              </div>
            </Sider>

            <Drawer
              placement="left"
              width={240}
              open={drawerOpen}
              onClose={() => setDrawerOpen(false)}
              title="Backup Panel"
              styles={{ body: { padding: 8 } }}
            >
              <Menu
                mode="inline"
                selectedKeys={[activeKey]}
                items={menuItems.map(({ key, icon, label }) => ({ key, icon, label }))}
                onClick={({ key }) => {
                  setActiveKey(key as NavKey);
                  setDrawerOpen(false);
                }}
              />
              <div style={{ padding: 12, display: 'flex', justifyContent: 'space-between' }}>
                <Button icon={<BulbOutlined />} size="small" onClick={cycleTheme}>
                  {themeLabel}
                </Button>
                <Button danger icon={<LogoutOutlined />} size="small" onClick={handleLogout}>
                  退出
                </Button>
              </div>
            </Drawer>

            <Layout>
              <header className="page-topbar">
                <Space size={12} align="center">
                  <Button
                    className="mobile-menu-trigger"
                    icon={<MenuOutlined />}
                    onClick={() => setDrawerOpen(true)}
                  />
                  <div>
                    <div className="page-topbar-title">{activeNav.label}</div>
                    <div className="page-topbar-sub">{activeNav.sub}</div>
                  </div>
                </Space>
                <Space size={10} align="center">
                  {data?.is_running ? (
                    <>
                      <Tag color="processing" style={{ margin: 0 }}>
                        {data.active_backup
                          ? `备份中 ${data.active_backup.percent}%`
                          : data.active_upload
                            ? `上传中 ${data.active_upload.percent}%`
                            : '任务执行中'}
                      </Tag>
                      <TopbarCancelButton onDone={() => void loadDashboard()} />
                    </>
                  ) : data?.active_backup ? (
                    <Tag color="processing" style={{ margin: 0 }}>
                      测试中 {data.active_backup.percent}%
                    </Tag>
                  ) : (
                    <Tag color="success" style={{ margin: 0 }}>
                      服务正常
                    </Tag>
                  )}
                  <Tooltip title={`切换主题（当前：${themeLabel}）`}>
                    <Button size="small" icon={<BulbOutlined />} onClick={cycleTheme}>
                      {themeLabel}
                    </Button>
                  </Tooltip>
                  <Tag style={{ margin: 0 }}>{username}</Tag>
                </Space>
              </header>

              <Content className="content-area">
                {!data ? (
                  <Spin />
                ) : (
                  <>
                    {activeKey === 'overview' && <OverviewPage data={data} onRefresh={() => void loadDashboard()} />}
                    {activeKey === 'tasks' && (
                      <TasksPage
                        tasks={data.tasks}
                        activeBackup={data.active_backup}
                        onRefresh={() => void loadDashboard()}
                      />
                    )}
                    {activeKey === 'schedule' && <SchedulePage data={data} onRefresh={() => void loadDashboard()} />}
                    {activeKey === 'baidu' && <BaiduPage data={data} onRefresh={() => void loadDashboard()} />}
                    {activeKey === 'logs' && <LogsPage initialLevel={data.logging.level} active={activeKey === 'logs'} />}
                    {activeKey === 'system' && (
                      <SystemPage
                        data={data}
                        onRefresh={() => void loadDashboard()}
                        onLogout={() => void handleLogout()}
                      />
                    )}
                  </>
                )}
              </Content>
            </Layout>
          </Layout>
        </div>
      )}
      </AntdApp>
    </ConfigProvider>
  );
}
