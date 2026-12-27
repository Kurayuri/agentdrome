import {
  BookOpen, Boxes, ChartColumn, ChartNoAxesCombined, Clock3, Cpu, FolderKanban, History,
  KeyRound, LayoutDashboard, Network, Puzzle, Settings2, Shuffle, UsersRound, type LucideIcon,
} from 'lucide-react'

const icons = new Map<string, LucideIcon>([
  ['book', BookOpen], ['boxes', Boxes], ['chart', ChartColumn], ['clock', Clock3],
  ['cpu', Cpu], ['folder', FolderKanban], ['history', History], ['key', KeyRound],
  ['network', Network], ['overview', LayoutDashboard], ['settings', Settings2],
  ['route', Shuffle], ['usage', ChartNoAxesCombined], ['users', UsersRound],
])

export function Icon({ name }: { name: string }) {
  const Component = icons.get(name) ?? Puzzle
  return <Component size={17} aria-hidden />
}
