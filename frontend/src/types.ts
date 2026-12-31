export type ThemeMode = 'light' | 'dark' | 'ultra-dark';

export interface ScheduleConfig {
  enabled: boolean;
  cron_expr: string;
  auto_upload_baidu: boolean;
  delete_after_upload: boolean;
}

export interface BackupTask {
  id: string;
  name: string;
  enabled: boolean;
  type: 'local_path' | 'remote_scp' | 'shell_command';
  output_name: string;
  source_path?: string;
  exclude_patterns?: string[];
  host?: string;
  port?: number;
  user?: string;
  ssh_key_path?: string;
  remote_path?: string;
  command?: string;
}

export interface BaiduConfig {
  client_id: string;
  client_secret: string;
  redirect_uri: string;
  remote_base_path: string;
  overwrite: boolean;
  archive_by_date: boolean;
  retain_days: number;
  chunk_size_mb: number;
  upload_concurrency: number;
}

export interface RemoteFileItem {
  fs_id: number;
  path: string;
  server_filename: string;
  size: number;
  isdir: number;
  server_mtime: number;
}

export interface BaiduStatus {
  authorized: boolean;
  expires_at: number | null;
  remaining_seconds: number;
  expired: boolean;
}

export interface WechatConfig {
  enabled: boolean;
  webhook_url: string;
}

export interface UpdateConfig {
  repo: string;
  proxy_url: string;
  github_mirror: string;
}

export interface LogConfig {
  level: string;
}

export interface BackupFileItem {
  name: string;
  size: number;
  modified: string;
}

export interface SshKeyItem {
  name: string;
  path: string;
  size: number;
  modified: string;
}

export interface TaskResult {
  task_id: string;
  task_name: string;
  success: boolean;
  message: string;
  duration_ms: number;
}

export interface UploadFileResult {
  local_path: string;
  remote_path: string;
  success: boolean;
  message: string;
}

export interface RunRecord {
  id: string;
  trigger: string;
  started_at: string;
  finished_at?: string | null;
  status: string;
  task_results: TaskResult[];
  upload_results: UploadFileResult[];
  summary: string;
}

export interface BackupProgress {
  run_id: string;
  phase: 'starting' | 'scanning' | 'archiving' | 'copying' | 'scp' | 'command' | 'uploading' | 'done' | 'cancelled' | 'error';
  current_task_index: number;
  total_tasks: number;
  task_name: string;
  processed_files: number;
  total_files: number;
  processed_bytes: number;
  total_bytes: number;
  percent: number;
  message: string;
}

export interface UploadProgress {
  id: string;
  file_name: string;
  remote_path: string;
  phase: 'receiving' | 'hashing' | 'uploading' | 'creating' | 'done' | 'error' | 'cancelled';
  current_file_index: number;
  total_files: number;
  uploaded_parts: number;
  total_parts: number;
  uploaded_bytes: number;
  total_bytes: number;
  percent: number;
  message: string;
}

export interface DashboardData {
  version: string;
  listen_addr: string;
  is_running: boolean;
  active_backup: BackupProgress | null;
  active_upload: UploadProgress | null;
  next_run: string | null;
  backup_dir: string;
  schedule: ScheduleConfig;
  tasks: BackupTask[];
  baidu: BaiduConfig;
  baidu_status: BaiduStatus;
  wechat: WechatConfig;
  update: UpdateConfig;
  logging: LogConfig;
  backup_files: BackupFileItem[];
  history: RunRecord[];
}

export interface UpdateCheckResult {
  current_version: string;
  latest_version: string;
  has_update: boolean;
  release_notes: string;
  published_at: string;
  asset_name: string;
  download_url: string;
}
