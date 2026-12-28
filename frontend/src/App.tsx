import { useCallback, useEffect, useState } from 'react';
import {
  App as AntdApp,
  Badge,
  Button,
  ConfigProvider,
  Drawer,
  Layout,
  Menu,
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

  // 任务运行时每 3 秒自动刷新状态
  useEffect(() => {
    if (!authenticated || !data?.is_running) return;
    const t = setInterval(() => {
      void loadDashboard();
    }, 3000);
    return () => clearInterval(t);
  }, [authenticated, data?.is_running, loadDashboard]);

  const handleLogout = async () => {
    await fetch('/api/auth/logout', { method: 'POST', credentials: 'include' }).catch(() => {});
    setAuthenticated(false);
    setData(null);
  };

  const isDark = themeMode !== 'light';
  const primaryColor = isDark ? '#22d3ee' : '#0891b2';

  const menuItems = [
    { key: 'overview', icon: <DashboardOutlined />, label: '系统概览' },
    { key: 'tasks', icon: <FolderOutlined />, label: '备份任务' },
    { key: 'schedule', icon: <ScheduleOutlined />, label: '定时与通知' },
    { key: 'baidu', icon: <CloudUploadOutlined />, label: '百度网盘' },
    { key: 'logs', icon: <FileTextOutlined />, label: '运行日志' },
    { key: 'system', icon: <SettingOutlined />, label: '系统与更新' },
  ];

  const themeLabel = themeMode === 'light' ? '亮色' : themeMode === 'dark' ? '深色' : '极黑';

  return (
    <ConfigProvider
      theme={{
        algorithm: isDark ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
        token: {
          colorPrimary: primaryColor,
          borderRadius: 10,
          colorBgContainer:
            themeMode === 'ultra-dark' ? '#060c16' : themeMode === 'dark' ? '#0a1322' : '#ffffff',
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
                  items={menuItems}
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
                items={menuItems}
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
              <Content className="content-area">
                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    marginBottom: 16,
                  }}
                >
                  <Space>
                    <Button
                      className="mobile-menu-trigger"
                      icon={<MenuOutlined />}
                      onClick={() => setDrawerOpen(true)}
                    />
                    <span style={{ fontSize: 18, fontWeight: 700 }}>
                      {menuItems.find((i) => i.key === activeKey)?.label}
                    </span>
                    {data?.is_running && <Tag color="processing">任务执行中...</Tag>}
                  </Space>
                  <Space>
                    <Tag>{username}</Tag>
                  </Space>
                </div>

                {!data ? (
                  <Spin />
                ) : (
                  <>
                    {activeKey === 'overview' && <OverviewPage data={data} onRefresh={() => void loadDashboard()} />}
                    {activeKey === 'tasks' && <TasksPage tasks={data.tasks} onRefresh={() => void loadDashboard()} />}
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
