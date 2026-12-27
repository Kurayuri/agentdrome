// Parse only the documented scalar subset. No source text is copied to the
// frame as executable code. The frame interprets these tags on one value.
export type Scalar = string | number | boolean | null
export type Expression =
  | ['value']
  | ['literal', Scalar]
  | ['+' | '===', Expression, Expression]
  | ['?:', Expression, Expression, Expression]

function invalid(): never {
  throw new Error('Unsupported page expression')
}

export function parseExpression(source: string): Expression {
  if (source.length > 256 || /[\\\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/u.test(source)) invalid()
  let cursor = 0, nodes = 0

  function take(token: string) {
    while (source[cursor] === ' ') ++cursor
    if (!source.startsWith(token, cursor)) return false
    cursor += token.length
    return true
  }

  // Also measure the resulting tree: a flat chain of additions can be deep
  // even without any recursion while parsing.
  function node(tree: Expression, height = 1) {
    if (++nodes > 32 || height > 8) invalid()
    return { tree, height }
  }

  function atom(depth: number): ReturnType<typeof node> {
    if (take('(')) {
      const inner = choice(depth + 1)
      if (!take(')')) invalid()
      return inner
    }
    if (take('value')) return node(['value'])
    if (take('true')) return node(['literal', true])
    if (take('false')) return node(['literal', false])
    if (take('null')) return node(['literal', null])
    const literal = /^(?:'[^']{0,64}'|"[^"]{0,64}"|(?:0|[1-9]\d{0,14})(?:\.\d{1,6})?)/.exec(source.slice(cursor))?.[0]
    if (!literal) invalid()
    cursor += literal.length
    return node(['literal', literal.startsWith("'") || literal.startsWith('"') ? literal.slice(1, -1) : Number(literal)])
  }

  function sum(depth: number) {
    let left = atom(depth)
    while (take('+')) {
      const right = atom(depth)
      left = node(['+', left.tree, right.tree], 1 + Math.max(left.height, right.height))
    }
    return left
  }

  function choice(depth: number): ReturnType<typeof node> {
    if (depth > 8) invalid()
    let test = sum(depth)
    if (take('===')) {
      const right = sum(depth)
      test = node(['===', test.tree, right.tree], 1 + Math.max(test.height, right.height))
    }
    if (!take('?')) return test
    const yes = choice(depth + 1)
    if (!take(':')) invalid()
    const no = choice(depth + 1)
    return node(['?:', test.tree, yes.tree, no.tree], 1 + Math.max(test.height, yes.height, no.height))
  }

  const result = choice(1)
  if (cursor !== source.length) invalid()
  return result.tree
}
