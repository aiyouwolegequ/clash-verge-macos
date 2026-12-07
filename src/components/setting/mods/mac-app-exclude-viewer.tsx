import { ExpandMore, Refresh as RefreshIcon } from '@mui/icons-material'
import {
  Accordion,
  AccordionDetails,
  AccordionSummary,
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
  Typography,
} from '@mui/material'
import { forwardRef, useId, useImperativeHandle, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import { BaseDialog } from '@/components/base'
import { useVerge } from '@/hooks/use-verge'
import { getMacosApps } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'

const DEFAULT_DNS_SERVERS = '223.5.5.5, 114.114.114.114'

interface AppSelection {
  selected: Set<string>
  unselected?: Set<string>
}

export interface MacAppExcludeViewerRef {
  open: () => void
}

export const MacAppExcludeViewer = forwardRef<MacAppExcludeViewerRef>(
  (_, ref) => {
    const [open, setOpen] = useState(false)
    const [search, setSearch] = useState('')
    const [apps, setApps] = useState<Awaited<ReturnType<typeof getMacosApps>>>()
    const [selection, setSelection] = useState<AppSelection>(() => ({
      selected: new Set(),
    }))
    const { selected, unselected } = selection
    const scanRequestRef = useRef(0)
    const [refreshing, setRefreshing] = useState(false)
    const [saving, setSaving] = useState(false)
    const [dnsExpanded, setDnsExpanded] = useState(false)
    const dnsId = useId()
    const [dnsDomains, setDnsDomains] = useState('')
    const [dnsNameserver, setDnsNameserver] = useState('')
    const [useForDirect, setUseForDirect] = useState(true)
    const { verge, patchVerge } = useVerge()

    useImperativeHandle(ref, () => ({
      open: async () => {
        setOpen(true)
        setApps(undefined)
        setSelection({
          selected: new Set(verge?.mac_exclude_apps),
          unselected: verge?.mac_direct_unselected_apps
            ? new Set(verge.mac_direct_unselected_apps)
            : undefined,
        })
        setDnsExpanded(false)
        setDnsDomains(verge?.mac_direct_dns?.domains.join('\n') ?? '')
        setDnsNameserver(
          verge?.mac_direct_dns?.nameserver.trim() || DEFAULT_DNS_SERVERS,
        )
        setUseForDirect(verge?.mac_direct_dns?.use_for_direct ?? true)
        await onRefresh()
      },
    }))

    const selectApps = (paths: string[], checked: boolean) => {
      setSelection((current) => {
        const nextSelected = new Set(current.selected)
        const nextUnselected = new Set(current.unselected)
        for (const path of paths) {
          if (checked) {
            nextSelected.add(path)
            nextUnselected.delete(path)
          } else {
            nextSelected.delete(path)
            nextUnselected.add(path)
          }
        }
        return { selected: nextSelected, unselected: nextUnselected }
      })
    }

    const filteredApps = (apps ?? []).filter(
      (app) =>
        app.name.toLowerCase().includes(search.toLowerCase()) ||
        app.path.toLowerCase().includes(search.toLowerCase()),
    )

    const unlistedSelections =
      apps && !refreshing
        ? [...selected].filter((path) => !apps.some((app) => app.path === path))
        : []

    const isAllSelected =
      filteredApps.length > 0 &&
      filteredApps.every((app) => selected.has(app.path))
    const isIndeterminate =
      !isAllSelected && filteredApps.some((app) => selected.has(app.path))

    const onRefresh = async () => {
      const request = ++scanRequestRef.current
      setRefreshing(true)
      try {
        const appList = await getMacosApps()
        if (request !== scanRequestRef.current) return
        const paths = appList.map((app) => app.path)
        setApps(appList)
        setSelection((current) => {
          // The first scan establishes the unchecked apps for a saved legacy selection.
          const hasLegacySelection =
            current.selected.size > 0 || Boolean(verge?.mac_direct_dns)
          const unselected =
            current.unselected ??
            new Set(
              hasLegacySelection
                ? paths.filter((path) => !current.selected.has(path))
                : [],
            )
          return {
            selected: new Set([
              ...current.selected,
              ...paths.filter((path) => !unselected.has(path)),
            ]),
            unselected,
          }
        })
      } catch (error) {
        if (request === scanRequestRef.current) showNotice.error(error)
      } finally {
        if (request === scanRequestRef.current) setRefreshing(false)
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
        okDisabled={refreshing || !apps}
        onOk={async () => {
          setSaving(true)
          try {
            await patchVerge({
              mac_exclude_apps: [...selected],
              mac_direct_unselected_apps: unselected && [...unselected],
              mac_direct_dns: {
                domains: dnsDomains.split(/\s+/).filter(Boolean),
                nameserver: dnsNameserver.trim() || DEFAULT_DNS_SERVERS,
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
        paperSx={{
          m: 2,
          width: 'calc(100% - 32px)',
          maxWidth: 720,
          height: 'calc(100% - 32px)',
          maxHeight: 760,
        }}
        contentSx={{
          p: 0,
          display: 'flex',
          flexDirection: 'column',
        }}
      >
        <Box
          sx={{
            px: 2,
            pt: 1,
            borderBottom: 1,
            borderColor: 'divider',
            display: 'flex',
            flexDirection: 'column',
            flexShrink: 0,
          }}
        >
          <Box sx={{ display: 'flex', gap: 1, alignItems: 'center' }}>
            <TextField
              size="small"
              placeholder="搜索应用..."
              variant="outlined"
              fullWidth
              slotProps={{ htmlInput: { 'aria-label': '搜索应用' } }}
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
                disabled={filteredApps.length === 0}
                onChange={() =>
                  selectApps(
                    filteredApps.map((app) => app.path),
                    !isAllSelected,
                  )
                }
              />
            }
            label="全选本页搜索结果"
          />
        </Box>
        <List
          disablePadding
          sx={{
            flex: 1,
            minHeight: 144,
            overflowY: 'auto',
          }}
        >
          {unlistedSelections.map((path) => (
            <ListItem key={path} disablePadding>
              <ListItemButton dense onClick={() => selectApps([path], false)}>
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
            const details = app.bundle_id
              ? `${app.bundle_id} · ${app.path}`
              : app.path
            return (
              <ListItem key={app.path} disablePadding>
                <ListItemButton
                  onClick={() =>
                    selectApps([app.path], !selected.has(app.path))
                  }
                  dense
                >
                  <ListItemIcon sx={{ minWidth: 40 }}>
                    <Checkbox
                      edge="start"
                      size="small"
                      checked={selected.has(app.path)}
                      tabIndex={-1}
                      disableRipple
                      slotProps={{ input: { 'aria-labelledby': labelId } }}
                    />
                  </ListItemIcon>
                  <ListItemText
                    id={labelId}
                    primary={app.name}
                    secondary={details}
                    slotProps={{
                      primary: { noWrap: true, title: app.name },
                      secondary: { noWrap: true, title: details },
                    }}
                    sx={{ my: 0 }}
                  />
                </ListItemButton>
              </ListItem>
            )
          })}
        </List>
        <Accordion
          disableGutters
          elevation={0}
          square
          expanded={dnsExpanded}
          onChange={(_, expanded) => setDnsExpanded(expanded)}
          sx={{
            flexShrink: 0,
            borderTop: 1,
            borderColor: 'divider',
            bgcolor: 'transparent',
            backgroundImage: 'none',
            '&::before': { display: 'none' },
          }}
        >
          <AccordionSummary
            id={`${dnsId}-header`}
            aria-controls={`${dnsId}-settings`}
            expandIcon={<ExpandMore />}
            sx={{ minHeight: 40, '& .MuiAccordionSummary-content': { my: 1 } }}
          >
            <Typography variant="body2">直连 DNS 设置</Typography>
          </AccordionSummary>
          <AccordionDetails
            sx={{
              display: 'grid',
              gridTemplateColumns: {
                xs: 'minmax(0, 1fr)',
                sm: 'repeat(2, minmax(0, 1fr))',
              },
              gap: 1,
              pt: 0.5,
            }}
          >
            <TextField
              label="直连 DNS 域名"
              helperText="每行一个完整域名，对所有应用生效。"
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
              helperText="IP 地址可附端口，多个地址用逗号分隔。"
              size="small"
              value={dnsNameserver}
              onChange={(e) => setDnsNameserver(e.target.value)}
              disabled={saving}
            />
            <FormControlLabel
              sx={{ gridColumn: '1 / -1' }}
              control={
                <Checkbox
                  size="small"
                  checked={useForDirect}
                  onChange={(_, checked) => setUseForDirect(checked)}
                  disabled={saving}
                />
              }
              label="为所选应用和其他 DIRECT 连接使用此 DNS（需启用 Mihomo DNS）"
            />
          </AccordionDetails>
        </Accordion>
      </BaseDialog>,
      document.body,
    )
  },
)
