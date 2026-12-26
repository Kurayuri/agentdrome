import { useState } from 'react'
import { appName, type Option, type Request, type Schema } from '../contracts'
import { fieldName, multiline, secret } from '../fields'
import { accountChoices, providerChoices } from '../native/catalog'
import { translate } from '../ui'

function Field({
  name,
  field,
  required,
  initial,
  options,
  onSelect,
}: {
  name: string
  field: Schema
  required: boolean
  initial?: unknown
  options?: Option[]
  onSelect: (name: string, value: string) => void
}) {
  const hidden = secret(name, field)
  const value = hidden ? '' : (initial ?? field.default ?? '')
  const label = fieldName(name, field)
  const choices = options ?? field.enum?.map((item) => ({
    value: String(item),
    label: name === 'app' ? appName(String(item)) : translate(String(item)),
  }))
  const numeric = field.type === 'integer' || field.type === 'number'
  const strings = field.type === 'array' && field.items?.type === 'string'
  const help = field.description
  if (field.type === 'boolean') {
    return (
      <label className="check-field">
        <input type="checkbox" name={name} defaultChecked={value === true} />
        {label}
      </label>
    )
  }
  if (strings && choices)
    return (
      <fieldset className="check-group">
        <legend>{label}</legend>
        {choices.map((option) => (
          <label key={option.value} className="check-field">
            <input
              name={name}
              type="checkbox"
              value={option.value}
              defaultChecked={Array.isArray(value) && value.includes(option.value)}
            />
            {option.label}
          </label>
        ))}
        {!choices.length && <small>当前没有可分配的节点</small>}
      </fieldset>
    )
  return (
    <label className="field">
      <span>
        {label}
        {required && <em> *</em>}
      </span>
      {choices ? (
        <select
          name={name}
          required={required}
          defaultValue={String(value)}
          onChange={(event) => onSelect(name, event.currentTarget.value)}
        >
          <option value="">请选择</option>
          {choices.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      ) : multiline(name, field) ? (
        <textarea
          name={name}
          rows={8}
          required={required}
          minLength={field.minLength}
          maxLength={field.maxLength}
          autoComplete="off"
          spellCheck={false}
          defaultValue={String(value)}
        />
      ) : field.type === 'object' || field.type === 'array' ? (
        <textarea
          name={name}
          rows={strings ? 2 : 5}
          required={required}
          spellCheck={false}
          placeholder={strings ? '使用逗号或换行分隔' : 'JSON'}
          defaultValue={
            strings && Array.isArray(value)
              ? value.join(', ')
              : typeof value === 'string'
                ? value
                : JSON.stringify(value, null, 2)
          }
        />
      ) : (
        <input
          name={name}
          required={required}
          defaultValue={String(value)}
          type={hidden ? 'password' : numeric ? 'number' : field.format === 'uri' ? 'url' : 'text'}
          autoComplete={hidden ? 'new-password' : 'off'}
          spellCheck={false}
          min={field.minimum}
          max={field.maximum}
          minLength={field.minLength}
          maxLength={field.maxLength}
          step={field.type === 'number' ? 'any' : undefined}
        />
      )}
      {help && <small>{help}</small>}
    </label>
  )
}

// Wire schemas can have sorted keys. Preserve declaration order within the
// remaining fields while placing dependent selections after their controls.
const order: Record<string, string[]> = {
  'account.save': ['id', 'name', 'app', 'kind', 'custody', 'api_key', 'nodes', 'group', 'tags'],
  'provider.save': ['id', 'name', 'app', 'account_id', 'protocol', 'base_url', 'balance_method', 'model'],
  'instance.save': ['id', 'name', 'account_id', 'project', 'args'],
  'pricing.save': ['model', 'tier', 'input', 'output', 'cache_read', 'cache_write'],
}

function orderedFields(id: string, schema: Schema) {
  const fields = Object.entries(schema.properties ?? {})
  if (!Object.hasOwn(order, id)) return fields
  const first = order[id]
  const rank = (key: string) => first.includes(key) ? first.indexOf(key) : first.length
  return fields.sort(([a], [b]) => rank(a) - rank(b))
}

// Only selections that determine the next fields live in state. The browser
// keeps the remaining values, including credentials, until form submission.
export function ActionFields({
  request: { action: { capability }, options, input },
  hub,
  reauthorize,
}: {
  request: Request
  hub: boolean
  reauthorize: boolean
}) {
  const schema = capability.input_schema
  const editing = Boolean(input?.id)
  const isAccount = capability.id === 'account.save'
  const isProvider = capability.id === 'provider.save'
  const isInstance = capability.id === 'instance.save'
  const [kind, setKind] = useState(input?.kind ?? 'native')
  const [custody, setCustody] = useState(input?.custody ?? 'local')
  const [app, setApp] = useState(input?.app)
  const [accountId, setAccountId] = useState(input?.account_id)
  const [balance, setBalance] = useState(input?.balance_method ?? 'none')
  const choices: Record<string, Option[] | undefined> | undefined = isProvider
    ? providerChoices(schema, options?.account_id ?? [], app, accountId)
    : isAccount
      ? { ...options, ...accountChoices(schema, app, kind, hub) }
      : options
  const fields = orderedFields(capability.id, schema)
  const needsKey = isAccount && kind === 'api_key' && (!input?.id || input?.status !== 'ready')

  function select(name: string, value: string) {
    if (isProvider) {
      if (name === 'balance_method') setBalance(value || 'none')
      if (name === 'app' || name === 'account_id') setBalance('none')
      if (name === 'app') {
        setApp(value)
        setAccountId(undefined)
      }
      if (name === 'account_id') setAccountId(value)
    }
    if (isAccount) {
      if (name === 'app') {
        setApp(value)
        setKind(accountChoices(schema, value, undefined, hub).kind[0]?.value ?? '')
        setCustody('local')
      }
      if (name === 'kind') {
        setKind(value)
        setCustody('local')
      }
      if (name === 'custody') setCustody(value)
    }
  }

  // Reset dependent controls when their owner changes. In particular, a key
  // typed for one account or custody mode must not survive a switch.
  function controlKey(key: string) {
    if (isProvider && ['protocol', 'balance_method', 'account_id', 'base_url'].includes(key))
      return JSON.stringify([key, app, key === 'account_id' ? '' : accountId])
    if (isAccount && ['kind', 'custody', 'api_key', 'nodes'].includes(key))
      return JSON.stringify([key, app, key === 'kind' ? '' : kind, key === 'api_key' ? custody : ''])
    return key
  }

  function initialValue(key: string) {
    if (isAccount && key === 'kind') return kind
    if (isAccount && key === 'custody') return custody
    if (isProvider && key === 'balance_method') return balance
    if (key === 'protocol' && choices?.protocol?.length === 1) return choices.protocol[0].value
    return input?.[key]
  }

  return fields.map(([key, field]) => {
    if (isAccount && key === 'if_revision') return null
    if (reauthorize && key !== 'api_key') {
      return ['id', 'name', 'app', 'kind', 'custody'].includes(key) && input?.[key] ? (
        <input type="hidden" key={key} name={key} value={String(input[key])} />
      ) : null
    }
    if (isAccount || (options && (isProvider || isInstance))) {
      if (
        isProvider &&
        key === 'balance_method' &&
        !choices?.account_id?.some((a) => a.value === accountId && a.kind === 'api_key')
      )
        return null
      if (
        key === 'id' ||
        (editing && (key === 'app' || (isAccount && ['kind', 'custody'].includes(key))))
      ) {
        return input?.[key] ? (
          <input type="hidden" key={key} name={key} value={String(input[key])} />
        ) : null
      }
      if (
        isProvider &&
        key === 'base_url' &&
        choices?.protocol?.length === 1 &&
        choices.protocol[0].value === 'native'
      )
        return null
      if (key === 'api_key' && kind !== 'api_key') return null
      if (key === 'nodes' && (custody !== 'hub' || kind !== 'api_key')) return null
      if (isAccount && key === 'custody' && kind === 'native')
        return <input key={key} type="hidden" name={key} value="local" />
    }
    const credential = needsKey && key === 'api_key'
    return (
      <Field
        key={controlKey(key)}
        name={key}
        onSelect={select}
        field={credential ? { ...field, description: '保存前请补充此账号的密钥。' } : field}
        required={Boolean(
          schema.required?.includes(key) || credential || (isProvider && key === 'base_url' && balance !== 'none'),
        )}
        initial={initialValue(key)}
        options={choices?.[key]}
      />
    )
  })
}
