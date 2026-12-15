export interface MonitorInfo {
  id: number;
  name: string;
  width: number;
  height: number;
  is_primary: boolean;
}

export interface BatteryInfo {
  has_battery: boolean;
  percent: number | null;
  ac_online: boolean;
  charging: boolean;
  low_battery_alert: boolean;
}

export interface DonateInfo {
  beneficiario: string;
  tipoChave: string;
  chavePix: string;
  qrImagem: string;
  qrDataUrl: string | null;
}

export interface MyDevice {
  id: string;
  name: string;
  fingerprint: string;
  host_addr: string;
  mac_addr: string | null;
  allow_unattended: boolean;
  online: boolean;
}

export interface FriendEntry {
  id: string;
  alias: string;
  code_or_fp: string;
  last_addr: string | null;
  online: boolean;
}

export interface TrustedDevice {
  id: string;
  device_name: string;
  fingerprint: string;
  added_at_unix: number;
}

export interface AppSettings {
  theme: string;
  density: string;
  reduce_animations: boolean;
  language: string;
  update_channel?: string;
  minimize_to_tray?: boolean;
  accept_connections?: boolean;
  start_with_windows?: boolean;
  quality_preset: string;
  fps_target: unknown;
  priority_mode: string;
  owner_hold_ms: number;
  unattended_enabled: boolean;
  unattended_password_hash?: string | null;
  edge_flow_enabled: boolean;
  edge_flow_side: string;
  privacy_curtain_enabled: boolean;
  signaling_url: string;
}

export interface PendingPeerInfo {
  request_id: string;
  device_name: string;
  fingerprint: string;
  remote_addr: string;
  transport_path?: string;
  requested_at_unix: number;
}

export interface ConnectedPeerInfo {
  device_name: string;
  fingerprint: string;
  remote_addr: string;
  transport_path?: string;
  connected_at_unix: number;
  control_state: string;
}

export interface HostStatusSnapshot {
  state: 'paused' | 'waiting' | 'incoming' | 'awaiting_approval' | 'connected' | 'error' | string;
  pid: number;
  access_code: string;
  permanent_id: string;
  bind_port: number;
  tcp_port?: number;
  ipv6_listening?: boolean;
  lan_addrs: string[];
  public_addr: string | null;
  nat_type: string;
  signaling_url: string;
  signaling_ok: boolean;
  signaling_latency_ms: number | null;
  signaling_error: string | null;
  firewall_rule_ok: boolean;
  pending_peer: PendingPeerInfo | null;
  connected_peer: ConnectedPeerInfo | null;
  last_event: string;
  updated_at_unix: number;
}

export interface DiagCheckItem {
  id: string;
  label: string;
  ok: boolean;
  detail: string;
}

export interface DiagnosePayload {
  ok: boolean;
  summary: string;
  checks: DiagCheckItem[];
}

export interface RemoteFriendRequest {
  id: string;
  from_id: string;
  from_name: string;
  to_id: string;
  status: string;
  ts_ms: number;
}

export interface FriendInboxPayload {
  incoming: RemoteFriendRequest[];
  accepted_outgoing: RemoteFriendRequest[];
}

export interface LanPeerDto {
  device_name: string;
  fingerprint: string;
  permanent_id?: string;
  addr: string;
}

export interface UpdateManifestDto {
  version: string;
  channel: string;
  release_date: string;
  windows_setup_url: string;
  windows_setup_sha256: string;
  release_notes: string;
}

export interface WhatsNewDto {
  version: string;
  release_notes: string;
  dismissed: boolean;
}

export interface UpdateStatusPayload {
  current_version: string;
  channel: 'stable' | 'beta';
  last_check_unix: number;
  available: UpdateManifestDto | null;
  downloaded_verified: boolean;
  apply_on_exit: boolean;
  whats_new: WhatsNewDto | null;
  last_rollback: string | null;
  last_error: string | null;
  session_active: boolean;
}

export interface StatusPayload {
  version: string;
  device_name: string;
  fingerprint: string;
  permanent_id: string;
  access_code: string;
  host_running: boolean;
  host_port: number;
  host_status: HostStatusSnapshot;
  firewall_ok: boolean;
  logs_dir: string;
  hw_encoder: string;
  ram_mb: number;
  cpu_pct: number;
  monitors: MonitorInfo[];
  battery: BatteryInfo;
  audio_render_count: number;
  audio_capture_count: number;
}

export interface AppStatePayload {
  devices: MyDevice[];
  friends: FriendEntry[];
  trusted_devices?: TrustedDevice[];
  settings: AppSettings;
}

export interface ShareInvitePayload {
  deep_link: string;
  message_pt: string;
  discord_markdown: string;
  whatsapp_url: string;
}

async function req<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, {
    headers: { 'Content-Type': 'application/json' },
    ...init,
  });
  if (!res.ok) {
    throw new Error(await res.text());
  }
  return (await res.json()) as T;
}

export const api = {
  status: () => req<StatusPayload>('/api/status'),
  renewCode: () => req<{ access_code: string }>('/api/code/renew', { method: 'POST' }),
  donate: () => req<DonateInfo>('/api/donate'),
  state: () => req<AppStatePayload>('/api/state'),
  saveSettings: (settings: AppSettings) =>
    req<AppStatePayload>('/api/settings', { method: 'POST', body: JSON.stringify(settings) }),
  addDevice: (dev: Omit<MyDevice, 'id' | 'online'>) =>
    req<AppStatePayload>('/api/devices', { method: 'POST', body: JSON.stringify(dev) }),
  removeDevice: (id: string) =>
    req<AppStatePayload>(`/api/devices/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  addFriend: (f: Omit<FriendEntry, 'id' | 'online'>) =>
    req<AppStatePayload>('/api/friends', { method: 'POST', body: JSON.stringify(f) }),
  removeFriend: (id: string) =>
    req<AppStatePayload>(`/api/friends/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  wakeOnLan: (mac: string) =>
    req<{ ok: boolean; message: string }>('/api/wol', { method: 'POST', body: JSON.stringify({ mac }) }),
  wakeAndConnect: (mac: string, target: string) =>
    req<{ ok: boolean; message: string }>('/api/devices/wake-connect', {
      method: 'POST',
      body: JSON.stringify({ mac, target }),
    }),
  revokeTrustedDevice: (fingerprint: string) =>
    req<AppStatePayload>('/api/trusted/revoke', { method: 'POST', body: JSON.stringify({ fingerprint }) }),
  setUnattendedPassword: (enabled: boolean, password: string) =>
    req<{ ok: boolean; unattended_enabled: boolean; has_password: boolean }>('/api/unattended/password', {
      method: 'POST',
      body: JSON.stringify({ enabled, password }),
    }),
  setWindowsStartup: (enabled: boolean) =>
    req<{ ok: boolean; start_with_windows: boolean }>('/api/settings/startup', {
      method: 'POST',
      body: JSON.stringify({ enabled }),
    }),
  invite: () => req<ShareInvitePayload>('/api/invite'),
  startHost: () => req<{ running: boolean }>('/api/host/start', { method: 'POST' }),
  stopHost: () => req<{ running: boolean }>('/api/host/stop', { method: 'POST' }),
  decideHostApproval: (
    request_id: string,
    approved: boolean,
    view_only = false,
    mode: 'control' | 'view_only' | 'timed_10m' | 'always_trust' | 'reject' = approved
      ? view_only
        ? 'view_only'
        : 'control'
      : 'reject'
  ) =>
    req<{ ok: boolean }>('/api/host/decision', {
      method: 'POST',
      body: JSON.stringify({ request_id, approved, view_only, mode }),
    }),
  allowFirewall: () => req<{ ok: boolean; message: string }>('/api/firewall/allow', { method: 'POST' }),
  openLogsFolder: () => req<{ ok: boolean }>('/api/logs/open', { method: 'POST' }),
  diagnose: () => req<DiagnosePayload>('/api/diagnose', { method: 'POST' }),
  quitApp: () => req<{ quitting: boolean }>('/api/app/quit', { method: 'POST' }),
  probeTarget: (target: string) =>
    req<{ ok: boolean; mode: string; message: string }>('/api/probe', {
      method: 'POST',
      body: JSON.stringify({ target }),
    }),
  scanLanPeers: () => req<{ peers: LanPeerDto[] }>('/api/lan/scan', { method: 'POST' }),
  friendInbox: () => req<FriendInboxPayload>('/api/friends/inbox'),
  sendFriendRequest: (to_id: string) =>
    req<{ ok: boolean }>('/api/friends/request', { method: 'POST', body: JSON.stringify({ to_id }) }),
  respondFriendRequest: (from_id: string, from_name: string, accept: boolean) =>
    req<{ ok: boolean }>('/api/friends/respond', {
      method: 'POST',
      body: JSON.stringify({ from_id, from_name, accept }),
    }),
  refreshPresence: () => req<AppStatePayload>('/api/presence/refresh', { method: 'POST' }),
  connectViewer: (target: string) =>
    req<{ ok: boolean; target: string }>('/api/viewer/connect', { method: 'POST', body: JSON.stringify({ target }) }),
  logs: () => req<{ lines: string[] }>('/api/logs'),
  updateStatus: () => req<UpdateStatusPayload>('/api/update/status'),
  checkUpdate: () => req<UpdateStatusPayload>('/api/update/check', { method: 'POST' }),
  setUpdateChannel: (channel: 'stable' | 'beta') =>
    req<UpdateStatusPayload>('/api/update/channel', { method: 'POST', body: JSON.stringify({ channel }) }),
  downloadUpdate: () => req<UpdateStatusPayload>('/api/update/download', { method: 'POST' }),
  applyUpdate: (mode: 'now' | 'on_exit') =>
    req<UpdateStatusPayload>('/api/update/apply', { method: 'POST', body: JSON.stringify({ mode }) }),
  dismissWhatsNew: () => req<UpdateStatusPayload>('/api/update/dismiss-whats-new', { method: 'POST' }),
};
