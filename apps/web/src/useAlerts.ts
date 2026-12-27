import { useEffect } from 'react'
import { category, type Source, type Conditions } from './notificationEvents'
import { deliver, type usePreferences } from './notificationStore'

type Options = ReturnType<typeof usePreferences>['prefs']

export function useAlerts(node: string, source: Source, checks: Conditions | undefined, at: number, prefs: Options) {
  useEffect(() => {
    if (!checks || !prefs[category[source]]) return
    let cancelled = false
    void deliver(node, source, checks, at, prefs.threshold, () => cancelled)
    return () => {
      cancelled = true
    }
  }, [node, source, checks, at, prefs])
}
