import { Refresh as RefreshIcon } from '@mui/icons-material'
import {
  Box,
  Checkbox,
  FormControlLabel,
  IconButton,
  List,
  ListItem,
  ListItemButton,
  ListItemIcon,
  ListItemText,
  TextField,
  Tooltip,
} from '@mui/material'
import { forwardRef, useImperativeHandle, useState } from 'react'
import { createPortal } from 'react-dom'

import { BaseDialog } from '@/components/base'
import { useVerge } from '@/hooks/use-verge'
import { getMacosApps } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'

export interface MacAppExcludeViewerRef {
  open: () => void
}

export const MacAppExcludeViewer = forwardRef<MacAppExcludeViewerRef>(
  (_, ref) => {
    const [open, setOpen] = useState(false)
    const [search, setSearch] = useState('')
    const [apps, setApps] = useState<Awaited<ReturnType<typeof getMacosApps>>>(
      [],
    )
    const [hasScanned, setHasScanned] = useState(false)
    const [selectedApps, setSelectedApps] = useState<string[]>([])
    const [refreshing, setRefreshing] = useState(false)
    const [saving, setSaving] = useState(false)
    const [dnsDomains, setDnsDomains] = useState('')
    const [dnsNameserver, setDnsNameserver] = useState('')
    const [useForDirect, setUseForDirect] = useState(false)
    const { verge, patchVerge } = useVerge()
    const excludeApps = verge?.mac_exclude_apps || []

    useImperativeHandle(ref, () => ({
      open: async () => {
        setOpen(true)
        setSelectedApps(excludeApps)
        setDnsDomains(verge?.mac_direct_dns?.domains.join('\n') ?? '')
        setDnsNameserver(verge?.mac_direct_dns?.nameserver ?? '')
        setUseForDirect(verge?.mac_direct_dns?.use_for_direct ?? false)
        await onRefresh()
      },
    }))

    const onToggle = (path: string) => {
      setSelectedApps((prev) =>
        prev.includes(path) ? prev.filter((a) => a !== path) : [...prev, path],
      )
    }

    const filteredApps = apps.filter(
      (app) =>
        app.name.toLowerCase().includes(search.toLowerCase()) ||
        app.path.toLowerCase().includes(search.toLowerCase()),
    )

    const unlistedSelections =
      hasScanned && !refreshing
        ? selectedApps.filter((path) => !apps.some((app) => app.path === path))
        : []

    const isAllSelected =
      filteredApps.length > 0 &&
      filteredApps.every((a) => selectedApps.includes(a.path))
    const isIndeterminate =
      !isAllSelected && filteredApps.some((a) => selectedApps.includes(a.path))

    const toggleAll = () => {
      let newExcludes = [...selectedApps]
      if (isAllSelected) {
        newExcludes = newExcludes.filter(
          (path) => !filteredApps.some((a) => a.path === path),
        )
      } else {
        const toAdd = filteredApps
          .filter((a) => !newExcludes.includes(a.path))
          .map((a) => a.path)
        newExcludes = [...newExcludes, ...toAdd]
      }
      setSelectedApps(newExcludes)
    }

    const onRefresh = async () => {
      setRefreshing(true)
      try {
        const appList = await getMacosApps()
        setApps(appList)
        setHasScanned(true)
      } catch (error) {
        showNotice.error(error)
      } finally {
        setRefreshing(false)
      }
    }

    return createPortal(
      <BaseDialog
        open={open}
        onClose={() => {
          if (!saving) setOpen(false)
        }}
        title="macOS 直连应用"
        okBtn="确定"
        loading={saving}
        onOk={async () => {
          setSaving(true)
          try {
            await patchVerge({
              mac_exclude_apps: selectedApps,
              mac_direct_dns: {
                domains: dnsDomains.split(/\s+/).filter(Boolean),
                nameserver: dnsNameserver.trim(),
                use_for_direct: useForDirect,
              },
            })
            setOpen(false)
          } catch (error) {
            showNotice.error(error)
          } finally {
            setSaving(false)
          }
        }}
        disableCancel
        contentSx={{
          width: 450,
          height: 600,
          p: 0,
          display: 'flex',
          flexDirection: 'column',
        }}
      >
        <Box
          sx={{
            p: 2,
            borderBottom: 1,
            borderColor: 'divider',
            display: 'flex',
            flexDirection: 'column',
            gap: 1,
          }}
        >
          <Box sx={{ display: 'flex', gap: 1, alignItems: 'center' }}>
            <TextField
              size="small"
              placeholder="搜索应用..."
              variant="outlined"
              fullWidth
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            <Tooltip title="刷新应用列表">
              <IconButton
                onClick={onRefresh}
                disabled={refreshing}
                size="small"
              >
                <RefreshIcon
                  sx={{
                    animation: refreshing
                      ? 'spin 1s linear infinite'
                      : undefined,
                    '@keyframes spin': {
                      '0%': { transform: 'rotate(0deg)' },
                      '100%': { transform: 'rotate(360deg)' },
                    },
                  }}
                />
              </IconButton>
            </Tooltip>
          </Box>
          <FormControlLabel
            control={
              <Checkbox
                size="small"
                checked={isAllSelected}
                indeterminate={isIndeterminate}
                onChange={toggleAll}
              />
            }
            label="全选本页搜索结果"
          />
        </Box>
        <List
          sx={{
            width: '100%',
            bgcolor: 'background.paper',
            flex: 1,
            overflowY: 'auto',
            pt: 0,
          }}
        >
          {unlistedSelections.map((path) => (
            <ListItem key={path} disablePadding>
              <ListItemButton dense onClick={() => onToggle(path)}>
                <ListItemText
                  primary="未在扫描列表中 · 点击移除"
                  secondary={path}
                  sx={{ wordBreak: 'break-all' }}
                />
              </ListItemButton>
            </ListItem>
          ))}
          {filteredApps.map((app) => {
            const labelId = `checkbox-list-label-${app.path}`
            return (
              <ListItem key={app.path} disablePadding>
                <ListItemButton onClick={() => onToggle(app.path)} dense>
                  <ListItemIcon>
                    <Checkbox
                      edge="start"
                      checked={selectedApps.includes(app.path)}
                      tabIndex={-1}
                      disableRipple
                      slotProps={{ input: { 'aria-labelledby': labelId } }}
                    />
                  </ListItemIcon>
                  <ListItemText
                    id={labelId}
                    primary={app.name}
                    secondary={
                      app.bundle_id
                        ? `${app.bundle_id} · ${app.path}`
                        : app.path
                    }
                    sx={{ wordBreak: 'break-all' }}
                  />
                </ListItemButton>
              </ListItem>
            )
          })}
        </List>
        <Box
          sx={{
            p: 2,
            borderTop: 1,
            borderColor: 'divider',
            display: 'flex',
            flexDirection: 'column',
            gap: 1,
          }}
        >
          <TextField
            label="直连 DNS 域名"
            helperText="每行一个完整域名。所有 App 对这些域名的查询均使用下方 DNS。"
            size="small"
            multiline
            minRows={2}
            maxRows={3}
            value={dnsDomains}
            onChange={(e) => setDnsDomains(e.target.value)}
            disabled={saving}
          />
          <TextField
            label="直连 DNS 服务器"
            helperText="填写 DNS 服务器 IP，可附端口。"
            size="small"
            value={dnsNameserver}
            onChange={(e) => setDnsNameserver(e.target.value)}
            disabled={saving}
          />
          <FormControlLabel
            control={
              <Checkbox
                size="small"
                checked={useForDirect}
                onChange={(_, checked) => setUseForDirect(checked)}
                disabled={saving}
              />
            }
            label="为所选 App 的直连出口使用此 DNS（也适用于其他 DIRECT 连接）"
          />
        </Box>
      </BaseDialog>,
      document.body,
    )
  },
)
