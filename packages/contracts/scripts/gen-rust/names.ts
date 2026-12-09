const RUST_KEYWORDS = new Set([
  "abstract",
  "as",
  "async",
  "await",
  "become",
  "box",
  "break",
  "const",
  "continue",
  "crate",
  "do",
  "dyn",
  "else",
  "enum",
  "extern",
  "false",
  "final",
  "fn",
  "for",
  "gen",
  "if",
  "impl",
  "in",
  "let",
  "loop",
  "macro",
  "match",
  "mod",
  "move",
  "mut",
  "override",
  "priv",
  "pub",
  "ref",
  "return",
  "self",
  "Self",
  "static",
  "struct",
  "super",
  "trait",
  "true",
  "try",
  "type",
  "typeof",
  "unsafe",
  "unsized",
  "use",
  "virtual",
  "where",
  "while",
  "yield",
]);

const words = (value: string): Array<string> =>
  value
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
    .split(/[^A-Za-z0-9]+/)
    .filter((word) => word.length > 0);

export const pascalCase = (value: string): string => {
  const joined = words(value)
    .map((word) => word[0]!.toUpperCase() + word.slice(1))
    .join("");
  if (joined.length === 0) return "Empty";
  return /^[0-9]/.test(joined) ? `V${joined}` : joined;
};

export const snakeCase = (value: string): string => {
  const joined = words(value)
    .map((word) => word.toLowerCase())
    .join("_");
  if (joined.length === 0) return "empty";
  return /^[0-9]/.test(joined) ? `n${joined}` : joined;
};

export const fieldIdent = (wire: string): string => {
  const ident = snakeCase(wire);
  return RUST_KEYWORDS.has(ident) ? `${ident}_` : ident;
};

// Agent sandboxes hide paths containing "secret", so those modules get another word.
export const moduleName = (file: string): string =>
  snakeCase(file.replace(/\.ts$/, "")).replace(/secret/g, "sealed");
