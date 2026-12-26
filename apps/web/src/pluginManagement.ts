import type { Fields, Request } from './contracts'

// Reserved host operations use the same invocation and confirmation flow as
// discovered capabilities. Plugins cannot declare their own "plugin.*" actions.
export function management(
  verb: 'enable' | 'disable' | 'bind' | 'unbind' | 'uninstall',
  title: string,
  input: Fields,
): Request {
  return {
    action: {
      app: '',
      instance: 'default',
      plugin: '',
      capability: {
        id: 'plugin.' + verb,
        title,
        effect: 'write',
        version: 1,
        visibility: 'local',
        resource: 'plugin',
        input_schema: {},
        output_schema: {},
        presentation: '',
        description: '',
      },
    },
    input,
    fixed: true,
  }
}
