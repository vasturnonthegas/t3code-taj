import * as Schema from "effect/Schema";
import * as SchemaAST from "effect/SchemaAST";

import { fieldIdent, pascalCase } from "./names.ts";

/** The parts of a runtime Schema object the walker reads; constructors keep their inputs on it. */
export interface SchemaLike {
  readonly ast: SchemaAST.AST;
  readonly fields?: Readonly<Record<string, SchemaLike>>;
  readonly members?: ReadonlyArray<SchemaLike>;
  readonly value?: SchemaLike;
  readonly key?: SchemaLike;
  readonly elements?: ReadonlyArray<SchemaLike>;
  readonly literals?: ReadonlyArray<SchemaAST.LiteralValue>;
  readonly literal?: SchemaAST.LiteralValue;
  readonly schema?: SchemaLike;
  readonly identifier?: string;
  readonly from?: SchemaLike;
  readonly to?: SchemaLike;
}

export const isSchemaLike = (value: unknown): value is SchemaLike =>
  (typeof value === "object" || typeof value === "function") &&
  value !== null &&
  "ast" in value &&
  SchemaAST.isAST(value.ast);

interface Node {
  readonly s?: SchemaLike | undefined;
  readonly ast: SchemaAST.AST;
}

interface Hint {
  readonly name: string;
  readonly module: string;
}

export interface Field {
  readonly wire: string;
  readonly ident: string;
  readonly ty: string;
  readonly attrs: ReadonlyArray<string>;
  readonly defaultJson?: unknown;
  readonly note?: string;
}

export interface Variant {
  readonly name: string;
  readonly ty: string;
  readonly tags: ReadonlyArray<string>;
}

export type Def =
  | {
      readonly kind: "struct";
      readonly name: string;
      readonly module: string;
      fields: Array<Field>;
    }
  | {
      readonly kind: "newtype";
      readonly name: string;
      readonly module: string;
      readonly repr: "string" | "int";
    }
  | {
      readonly kind: "stringEnum";
      readonly name: string;
      readonly module: string;
      readonly literals: ReadonlyArray<string>;
    }
  | {
      readonly kind: "tagged";
      readonly name: string;
      readonly module: string;
      readonly tag: string;
      variants: Array<Variant>;
    }
  | {
      readonly kind: "untagged";
      readonly name: string;
      readonly module: string;
      variants: Array<Variant>;
    };

export interface ExportName {
  readonly name: string;
  readonly module: string;
}

const PREFERRED_TAGS = ["type", "kind", "_tag", "target"];
const FALLBACK_VARIANT = "Unrecognized";

const node = (s: SchemaLike): Node => ({ s, ast: s.ast });
const astNode = (ast: SchemaAST.AST): Node => ({ ast });

const isNullish = (ast: SchemaAST.AST) =>
  ast._tag === "Null" || ast._tag === "Undefined" || ast._tag === "Void";

const representationIds = (ast: SchemaAST.AST): Array<string> => {
  const ids: Array<string> = [];
  const visit = (check: SchemaAST.Check<unknown>) => {
    if (check._tag === "FilterGroup") {
      for (const inner of check.checks) visit(inner);
      return;
    }
    const representation = check.annotations?.["representation"];
    if (typeof representation === "object" && representation !== null && "id" in representation) {
      ids.push(String(representation.id));
    }
  };
  for (const check of ast.checks ?? []) visit(check);
  return ids;
};

const isIntAst = (ast: SchemaAST.AST) =>
  representationIds(ast).some((id) => /isInt|isUint|isSafeInteger/.test(id));

const expectedOf = (ast: SchemaAST.AST): string =>
  typeof ast.annotations?.["expected"] === "string" ? ast.annotations["expected"] : "";

const isDateTimeAst = (ast: SchemaAST.AST) =>
  ast._tag === "Declaration" && /DateTime/.test(expectedOf(ast));

const jsonEncodedAst = (ast: SchemaAST.AST): SchemaAST.AST =>
  SchemaAST.toEncoded(Schema.toCodecJson(Schema.make(ast)).ast);

const stripContext = (ast: SchemaAST.AST): SchemaAST.AST =>
  ast.context === undefined ? ast : SchemaAST.replaceContext(ast, undefined);

const isOpaqueAst = (ast: SchemaAST.AST): boolean => {
  const bare = stripContext(ast);
  if (bare._tag === "Unknown" || bare._tag === "Any") return true;
  if (bare._tag !== "Declaration" || isDateTimeAst(bare)) return false;
  const encoded = jsonEncodedAst(bare);
  return encoded._tag === "Declaration" || encoded._tag === "Unknown" || encoded._tag === "Any";
};

const isOptionalAst = (ast: SchemaAST.AST) => ast.context?.isOptional === true;

const requiredCount = (n: Node): number => {
  const ast = SchemaAST.toEncoded(n.ast);
  return ast._tag === "Objects"
    ? ast.propertySignatures.filter((property) => !isOptionalAst(property.type)).length
    : 0;
};

const stringLiteralsOf = (n: Node): ReadonlyArray<string> | undefined => {
  if (isOptionalAst(n.ast)) return undefined;
  const ast = SchemaAST.toEncoded(n.ast);
  if (ast._tag === "Literal") return typeof ast.literal === "string" ? [ast.literal] : undefined;
  if (ast._tag === "Union" && ast.types.length > 0) {
    const literals: Array<string> = [];
    for (const member of ast.types) {
      if (member._tag !== "Literal" || typeof member.literal !== "string") return undefined;
      literals.push(member.literal);
    }
    return literals;
  }
  return undefined;
};

export class Model {
  readonly defs = new Map<string, Def>();
  readonly notes: Array<string> = [];
  private readonly cache = new Map<object, string>();
  private readonly variantCache = new Map<object, Map<string, string>>();
  private readonly unionCache = new Map<string, string>();
  private readonly enumCache = new Map<string, string>();

  private readonly exportsBySchema: ReadonlyMap<object, ExportName>;
  private readonly exportsByAst: ReadonlyMap<SchemaAST.AST, ExportName>;

  constructor(
    exportsBySchema: ReadonlyMap<object, ExportName>,
    exportsByAst: ReadonlyMap<SchemaAST.AST, ExportName>,
  ) {
    this.exportsBySchema = exportsBySchema;
    this.exportsByAst = exportsByAst;
  }

  resolveRoot(schema: SchemaLike, hint: Hint): string {
    return this.resolve(node(schema), hint);
  }

  private exportOf(n: Node): ExportName | undefined {
    return n.s === undefined
      ? this.exportsByAst.get(n.ast)
      : (this.exportsBySchema.get(n.s) ?? this.exportsByAst.get(n.ast));
  }

  private claim(desired: string, def: Def): string {
    let name = desired;
    for (let index = 2; this.defs.has(name); index++) name = `${desired}${index}`;
    this.defs.set(name, { ...def, name });
    return name;
  }

  private resolve(n: Node, hint: Hint): string {
    const key = n.s ?? n.ast;
    const cached = this.cache.get(key);
    if (cached !== undefined) return cached;
    const named = this.exportOf(n);
    const ty = this.resolveUncached(n, named ?? hint);
    this.cache.set(key, ty);
    return ty;
  }

  private resolveUncached(n: Node, hint: Hint): string {
    const s = n.s;
    if (s === undefined) return this.resolveAst(n.ast, hint);
    if (typeof s.identifier === "string" && s.schema !== undefined) {
      return this.brand(s.identifier, s.schema, hint.module);
    }
    if (s.ast._tag === "Declaration" && s.fields !== undefined) {
      const name = typeof s.identifier === "string" ? s.identifier : hint.name;
      return this.struct(Object.entries(s.fields), { name, module: hint.module }, new Set(), s);
    }
    if (s.from !== undefined && s.to !== undefined) return this.decodeTo(s.from, s.to, hint);
    if (n.ast._tag === "Objects" && s.fields !== undefined) {
      return this.struct(Object.entries(s.fields), hint, new Set(), s);
    }
    if (n.ast._tag === "Objects" && s.key !== undefined && s.value !== undefined) {
      return `std::collections::BTreeMap<String, ${this.resolve(node(s.value), { ...hint, name: `${hint.name}Value` })}>`;
    }
    if (n.ast._tag === "Arrays" && s.value !== undefined) {
      return `Vec<${this.resolve(node(s.value), { ...hint, name: `${hint.name}Item` })}>`;
    }
    if (n.ast._tag === "Arrays" && s.elements !== undefined) {
      return this.tuple(s.elements.map(node), hint);
    }
    if (s.members !== undefined && n.ast._tag === "Union") {
      return this.union(s.members.map(node), hint);
    }
    if (s.schema !== undefined) return this.resolve(node(s.schema), hint);
    return this.resolveAst(n.ast, hint);
  }

  private brand(identifier: string, inner: SchemaLike, module: string): string {
    const base = this.resolve(node(inner), { name: identifier, module });
    if (base !== "String" && base !== "i64") return base;
    if (this.defs.get(identifier)?.kind === "newtype") return identifier;
    return this.claim(identifier, {
      kind: "newtype",
      name: identifier,
      module,
      repr: base === "String" ? "string" : "int",
    });
  }

  private decodeTo(from: SchemaLike, to: SchemaLike, hint: Hint): string {
    if (isDateTimeAst(SchemaAST.toType(to.ast))) return "crate::IsoDateTime";
    if (isOpaqueAst(from.ast)) return this.resolve(node(to), hint);
    const element = this.forwardCompatibleArrayElement(from, to);
    if (element !== undefined) {
      return `crate::LenientVec<${this.resolve(node(element), { ...hint, name: `${hint.name}Item` })}>`;
    }
    if (isOptionalAst(from.ast) && !isOptionalAst(to.ast)) return this.resolve(node(to), hint);
    if (this.isLooseSourceOf(from, to)) return this.resolve(node(to), hint);
    return this.resolve(node(from), hint);
  }

  /** A legacy-tolerant source struct (`Unknown` fields) whose encode writes the stricter `to` shape. */
  private isLooseSourceOf(from: SchemaLike, to: SchemaLike): boolean {
    if (from.ast._tag === "Arrays" && to.ast._tag === "Arrays") {
      const element = from.value?.ast ?? from.ast.rest[0];
      return element !== undefined && isOpaqueAst(element);
    }
    const fromShape = this.shapeOf(node(from));
    const toShape = this.shapeOf(node(to));
    if (fromShape === undefined || toShape === undefined) return false;
    const fromKeys = new Map(fromShape);
    return (
      toShape.every(([key]) => fromKeys.has(key)) &&
      fromShape.some(([, value]) => isOpaqueAst(value.ast))
    );
  }

  /** `ForwardCompatibleArray(element)`: unreadable elements are dropped instead of failing. */
  private forwardCompatibleArrayElement(from: SchemaLike, to: SchemaLike) {
    if (from.ast._tag !== "Arrays" || to.ast._tag !== "Arrays") return undefined;
    const union = from.value?.schema;
    const members = union?.members;
    if (members === undefined || members.length !== 2) return undefined;
    return members[1]?.ast._tag === "Unknown" ? members[0] : undefined;
  }

  private resolveAst(ast: SchemaAST.AST, hint: Hint): string {
    const named = this.exportsByAst.get(ast);
    if (named !== undefined && named.name !== hint.name) return this.resolve(astNode(ast), named);
    switch (ast._tag) {
      case "String":
      case "TemplateLiteral":
      case "BigInt":
      case "Enum":
      case "Symbol":
      case "UniqueSymbol":
        return "String";
      case "Number":
        return isIntAst(ast) ? "i64" : "f64";
      case "Boolean":
        return "bool";
      case "Literal":
        if (typeof ast.literal === "string" || typeof ast.literal === "bigint") return "String";
        if (typeof ast.literal === "boolean") return "bool";
        return Number.isInteger(ast.literal) ? "i64" : "f64";
      case "Null":
      case "Undefined":
      case "Void":
        return "()";
      case "Never":
        return "crate::Never";
      case "Unknown":
      case "Any":
      case "ObjectKeyword":
        return "serde_json::Value";
      case "Suspend":
        return `Box<${this.resolve(astNode(ast.thunk()), hint)}>`;
      case "Union":
        return this.union(ast.types.map(astNode), hint);
      case "Arrays":
        if (ast.elements.length === 0 && ast.rest.length === 1) {
          return `Vec<${this.resolve(astNode(ast.rest[0]!), { ...hint, name: `${hint.name}Item` })}>`;
        }
        return this.tuple(ast.elements.map(astNode), hint);
      case "Objects": {
        if (ast.propertySignatures.length === 0 && ast.indexSignatures.length === 1) {
          const value = ast.indexSignatures[0]!.type;
          return `std::collections::BTreeMap<String, ${this.resolve(astNode(value), { ...hint, name: `${hint.name}Value` })}>`;
        }
        if (ast.encoding !== undefined) return this.resolveAst(SchemaAST.toEncoded(ast), hint);
        const entries = ast.propertySignatures.map(
          (property) => [String(property.name), { ast: property.type }] as const,
        );
        return this.struct(entries, hint, new Set(), ast);
      }
      case "Declaration": {
        if (isDateTimeAst(ast)) return "crate::IsoDateTime";
        const encoded = jsonEncodedAst(ast);
        if (encoded !== ast && encoded._tag !== "Declaration") {
          const identifier = SchemaAST.resolveIdentifier(ast);
          return this.resolve(astNode(encoded), identifier ? { ...hint, name: identifier } : hint);
        }
        this.notes.push(`${hint.name}: opaque declaration "${expectedOf(ast)}" kept as JSON`);
        return "serde_json::Value";
      }
    }
  }

  private tuple(elements: ReadonlyArray<Node>, hint: Hint): string {
    const types = elements.map((element, index) =>
      this.resolve(element, { ...hint, name: `${hint.name}${index}` }),
    );
    return types.length === 1 ? `(${types[0]},)` : `(${types.join(", ")})`;
  }

  private flattenUnion(members: ReadonlyArray<Node>): Array<Node> {
    const out: Array<Node> = [];
    for (const member of members) {
      const unnamedUnion =
        member.ast._tag === "Union" && this.exportOf(member) === undefined && !member.s?.literals;
      if (unnamedUnion && member.s?.members !== undefined)
        out.push(...this.flattenUnion(member.s.members.map(node)));
      else if (unnamedUnion && member.s === undefined && member.ast._tag === "Union") {
        out.push(...this.flattenUnion(member.ast.types.map(astNode)));
      } else out.push(member);
    }
    return out;
  }

  /** Decode-only members (forward-compatible fallbacks) never appear on the wire as written. */
  private isDecodeOnly(n: Node): boolean {
    const { from, to } = n.s ?? {};
    if (from === undefined || to === undefined) return false;
    const toType = SchemaAST.toType(to.ast)._tag;
    if (toType === "Declaration" || toType === "Union") return true;
    const fromShape = this.shapeOf(node(from));
    const toShape = this.shapeOf(node(to));
    if (fromShape === undefined || toShape === undefined) return false;
    const tags = (shape: ReadonlyArray<readonly [string, Node]>) =>
      shape.flatMap(([key, value]) =>
        (stringLiteralsOf(value) ?? []).map((lit) => `${key}=${lit}`),
      );
    const toTags = new Set(tags(toShape));
    return tags(fromShape).some((tag) => !toTags.has(tag));
  }

  private wireMembers(rawMembers: ReadonlyArray<Node>) {
    let nullable = false;
    const members: Array<Node> = [];
    for (const member of this.flattenUnion(rawMembers)) {
      if (isNullish(member.ast)) nullable = true;
      else if (!this.isDecodeOnly(member)) members.push(member);
    }
    return { nullable, members };
  }

  private membersKey(members: ReadonlyArray<Node>): string {
    return members.map((member) => this.identityId(member.s ?? member.ast)).join(",");
  }

  private exportedUnions: Map<string, SchemaLike> | undefined;

  /** Reuses an exported union's name when another union repeats its members (`ForwardCompatibleUnion(X.members)`). */
  private exportedUnionWith(members: ReadonlyArray<Node>): SchemaLike | undefined {
    if (this.exportedUnions === undefined) {
      this.exportedUnions = new Map();
      for (const schema of this.exportsBySchema.keys()) {
        if (!isSchemaLike(schema) || schema.members === undefined || schema.literals) continue;
        const { members: wire } = this.wireMembers(schema.members.map(node));
        if (wire.length > 1) this.exportedUnions.set(this.membersKey(wire), schema);
      }
    }
    return this.exportedUnions.get(this.membersKey(members));
  }

  private union(rawMembers: ReadonlyArray<Node>, hint: Hint): string {
    const { nullable, members } = this.wireMembers(rawMembers);
    if (members.length === 0) return "()";
    const exported = members.length > 1 ? this.exportedUnionWith(members) : undefined;
    const inner =
      members.length === 1
        ? this.resolve(members[0]!, hint)
        : exported !== undefined && this.exportsBySchema.get(exported)!.name !== hint.name
          ? this.resolve(node(exported), hint)
          : this.multiUnion(members, hint);
    return nullable ? `Option<${inner}>` : inner;
  }

  private multiUnion(members: ReadonlyArray<Node>, hint: Hint): string {
    const literalSets = members.map(stringLiteralsOf);
    if (literalSets.every((set) => set !== undefined)) {
      return this.stringEnum([...new Set(literalSets.flat())], hint);
    }
    if (members.every((member) => member.ast._tag === "Literal" || member.ast._tag === "String")) {
      return "String";
    }
    const shapes = members.map((member) => this.shapeOf(member));
    if (shapes.every((shape) => shape !== undefined)) {
      const tagged = this.tagged(members, shapes, hint, new Set());
      if (tagged !== undefined) return tagged;
    }
    return this.untagged(members, hint);
  }

  private stringEnum(literals: ReadonlyArray<string>, hint: Hint): string {
    const key = JSON.stringify([...literals].sort());
    const cached = this.enumCache.get(key);
    if (cached !== undefined) return cached;
    const name = this.claim(hint.name, {
      kind: "stringEnum",
      name: hint.name,
      module: hint.module,
      literals,
    });
    this.enumCache.set(key, name);
    return name;
  }

  private shapeOf(n: Node): ReadonlyArray<readonly [string, Node]> | undefined {
    const s = n.s;
    if (s !== undefined) {
      if (s.fields !== undefined && (n.ast._tag === "Objects" || n.ast._tag === "Declaration")) {
        return Object.entries(s.fields).map(([key, value]) => [key, node(value)] as const);
      }
      if (s.from !== undefined && s.to !== undefined) {
        return isOpaqueAst(s.from.ast) ? undefined : this.shapeOf(node(s.from));
      }
      if (s.schema !== undefined && s.identifier === undefined) return this.shapeOf(node(s.schema));
    }
    if (
      n.ast._tag === "Objects" &&
      n.ast.indexSignatures.length === 0 &&
      n.ast.encoding === undefined
    ) {
      return n.ast.propertySignatures.map(
        (property) => [String(property.name), astNode(property.type)] as const,
      );
    }
    return undefined;
  }

  private tagged(
    members: ReadonlyArray<Node>,
    shapes: ReadonlyArray<ReadonlyArray<readonly [string, Node]>>,
    hint: Hint,
    excluded: ReadonlySet<string>,
  ): string | undefined {
    const tag = this.discriminator(shapes, excluded);
    if (tag === undefined) return undefined;
    const memberTags = shapes.map((shape) =>
      stringLiteralsOf(shape.find(([key]) => key === tag)![1])!,
    );
    const cacheKey = `${tag}|${[...excluded].join(",")}|${members.map((m) => this.identityId(m.s ?? m.ast)).join(",")}`;
    const cached = this.unionCache.get(cacheKey);
    if (cached !== undefined) return cached;

    const name = this.claim(hint.name, {
      kind: "tagged",
      name: hint.name,
      module: hint.module,
      tag,
      variants: [],
    });
    this.unionCache.set(cacheKey, name);
    const variants: Array<Variant> = [];
    const variantNames = new Set([FALLBACK_VARIANT]);
    const variantName = (literals: ReadonlyArray<string>) => {
      const base = pascalCase(literals[0]!);
      let candidate = base;
      for (let index = 2; variantNames.has(candidate); index++) candidate = `${base}${index}`;
      variantNames.add(candidate);
      return candidate;
    };
    const owners = new Map<string, Array<number>>();
    memberTags.forEach((literals, index) => {
      for (const literal of literals) owners.set(literal, [...(owners.get(literal) ?? []), index]);
    });
    const handled = new Set<number>();
    memberTags.forEach((literals, index) => {
      if (handled.has(index)) return;
      const shared = literals.some((literal) => owners.get(literal)!.length > 1);
      if (!shared) {
        handled.add(index);
        const vName = variantName(literals);
        const strip = literals.length === 1 ? new Set([...excluded, tag]) : excluded;
        const ty = this.variantType(
          members[index]!,
          shapes[index]!,
          `${name}${vName}`,
          hint.module,
          strip,
        );
        variants.push({ name: vName, ty, tags: literals });
        return;
      }
      if (literals.length !== 1) {
        throw new Error(`${hint.name}: member with tags ${literals.join("|")} shares a tag`);
      }
      const group = owners.get(literals[0]!)!;
      for (const groupIndex of group) handled.add(groupIndex);
      const vName = variantName(literals);
      const nested = this.tagged(
        group.map((groupIndex) => members[groupIndex]!),
        group.map((groupIndex) => shapes[groupIndex]!),
        { name: `${name}${vName}`, module: hint.module },
        new Set([...excluded, tag]),
      );
      const ty =
        nested ??
        this.untagged(
          group
            .map((groupIndex) => members[groupIndex]!)
            .sort((a, b) => requiredCount(b) - requiredCount(a)),
          { name: `${name}${vName}`, module: hint.module },
        );
      variants.push({ name: vName, ty, tags: literals });
    });
    const def = this.defs.get(name);
    if (def?.kind === "tagged") def.variants = variants;
    return name;
  }

  private identities = new Map<object, number>();
  private identityId(value: object): number {
    let id = this.identities.get(value);
    if (id === undefined) {
      id = this.identities.size;
      this.identities.set(value, id);
    }
    return id;
  }

  private discriminator(
    shapes: ReadonlyArray<ReadonlyArray<readonly [string, Node]>>,
    excluded: ReadonlySet<string>,
  ): string | undefined {
    const firstKeys = shapes[0]!.map(([key]) => key);
    const candidates = [
      ...PREFERRED_TAGS.filter((key) => firstKeys.includes(key)),
      ...firstKeys.filter((key) => !PREFERRED_TAGS.includes(key)),
    ].filter((key) => !excluded.has(key));
    return candidates.find((key) =>
      shapes.every((shape) => {
        const field = shape.find(([name]) => name === key);
        return field !== undefined && stringLiteralsOf(field[1]) !== undefined;
      }),
    );
  }

  private variantType(
    member: Node,
    shape: ReadonlyArray<readonly [string, Node]>,
    name: string,
    module: string,
    strip: ReadonlySet<string>,
  ): string {
    if (this.exportOf(member) !== undefined || member.s?.ast._tag === "Declaration") {
      return this.resolve(member, { name, module });
    }
    const identity = member.s ?? member.ast;
    const stripKey = [...strip].sort().join(",");
    const byStrip = this.variantCache.get(identity) ?? new Map<string, string>();
    this.variantCache.set(identity, byStrip);
    const cached = byStrip.get(stripKey);
    if (cached !== undefined) return cached;
    const ty = this.struct(shape, { name, module }, strip, undefined);
    byStrip.set(stripKey, ty);
    return ty;
  }

  private untagged(members: ReadonlyArray<Node>, hint: Hint): string {
    const name = this.claim(hint.name, {
      kind: "untagged",
      name: hint.name,
      module: hint.module,
      variants: [],
    });
    const used = new Set<string>();
    const variants = members.map((member, index) => {
      const ty = this.resolve(member, { ...hint, name: `${name}${index}` });
      let vName = pascalCase(ty.replace(/^.*::/, "").replace(/[<>(), ]+/g, " "));
      for (let suffix = 2; used.has(vName); suffix++) vName = `${vName}${suffix}`;
      used.add(vName);
      return { name: vName, ty, tags: [] };
    });
    const def = this.defs.get(name);
    if (def?.kind === "untagged") def.variants = variants;
    return name;
  }

  private struct(
    entries: ReadonlyArray<readonly [string, SchemaLike | Node]>,
    hint: Hint,
    strip: ReadonlySet<string>,
    identity: object | undefined,
  ): string {
    const name = this.claim(hint.name, {
      kind: "struct",
      name: hint.name,
      module: hint.module,
      fields: [],
    });
    if (identity !== undefined) this.cache.set(identity, name);
    if (isSchemaLike(identity) && this.exportsByAst.has(identity.ast))
      this.cache.set(identity.ast, name);
    const fields: Array<Field> = [];
    for (const [wire, value] of entries) {
      if (strip.has(wire)) continue;
      const fieldNode = isSchemaLike(value) && !("s" in value) ? node(value) : (value as Node);
      fields.push(
        this.field(wire, fieldNode, { name: `${name}${pascalCase(wire)}`, module: hint.module }),
      );
    }
    const def = this.defs.get(name);
    if (def?.kind === "struct") def.fields = fields;
    return name;
  }

  /** Peels optional/brandless wrappers and nested unions: the non-nullish members plus whether `null` is allowed. */
  private nullable(n: Node): { readonly core: Node; readonly hasNull: boolean } {
    const members: Array<Node> = [];
    let hasNull = false;
    const visit = (current: Node) => {
      const s = current.s;
      if (s !== undefined && s.schema !== undefined && s.identifier === undefined && !s.members) {
        visit(node(s.schema));
        return;
      }
      const unnamedUnion =
        current.ast._tag === "Union" && this.exportOf(current) === undefined && !s?.literals;
      if (!unnamedUnion) {
        if (current.ast._tag === "Null") hasNull = true;
        else if (!isNullish(current.ast)) members.push(current);
        return;
      }
      for (const member of s?.members?.map(node) ??
        (current.ast as SchemaAST.Union).types.map(astNode))
        visit(member);
    };
    visit(n);
    if (members.length === 1) return { core: members[0]!, hasNull };
    const s = n.s;
    const unwrapped =
      s !== undefined && s.schema !== undefined && s.identifier === undefined && !s.members
        ? node(s.schema)
        : n;
    return { core: members.length === 0 ? n : unwrapped, hasNull };
  }

  private field(wire: string, n: Node, hint: Hint): Field {
    const ident = fieldIdent(wire);
    const s = n.s;
    const base = { wire, ident };
    if (s?.from !== undefined && s.to !== undefined && isOpaqueAst(s.from.ast)) {
      const inner = this.resolve(this.nullable(node(s.to)).core, hint);
      const keyOptional = isOptionalAst(s.from.ast);
      return {
        ...base,
        ty: `Option<${inner}>`,
        attrs: [
          "default",
          `deserialize_with = "crate::serde_ext::lenient::deserialize"`,
          ...(keyOptional ? [`skip_serializing_if = "Option::is_none"`] : []),
        ],
      };
    }
    if (
      s?.from !== undefined &&
      s.to !== undefined &&
      isOptionalAst(s.from.ast) &&
      (!isOptionalAst(s.to.ast) || decodingDefault(wire, s) !== undefined)
    ) {
      const { core, hasNull } = this.nullable(node(s.to));
      const resolved = this.resolve(core, hint);
      const ty = hasNull && !resolved.startsWith("Option<") ? `Option<${resolved}>` : resolved;
      const defaultJson = decodingDefault(wire, s);
      if (defaultJson === undefined) {
        this.notes.push(
          `${hint.name}: decoding default could not be computed; field made optional`,
        );
        return {
          ...base,
          ty: `Option<${ty}>`,
          attrs: ["default", `skip_serializing_if = "Option::is_none"`],
        };
      }
      return { ...base, ty, attrs: [], defaultJson };
    }
    if (isOptionalAst(n.ast)) {
      const { core, hasNull } = this.nullable(n);
      const resolved = this.resolve(core, hint);
      const ty = resolved.replace(/^Option<(.*)>$/, "$1");
      if (hasNull || ty !== resolved) {
        return {
          ...base,
          ty: `Option<Option<${ty}>>`,
          attrs: [
            "default",
            `skip_serializing_if = "Option::is_none"`,
            `with = "crate::serde_ext::tri_state"`,
          ],
        };
      }
      return {
        ...base,
        ty: `Option<${ty}>`,
        attrs: ["default", `skip_serializing_if = "Option::is_none"`],
      };
    }
    const ty = this.resolve(n, hint);
    return { ...base, ty, attrs: [] };
  }

  private readonly renames = new Map<string, string>();

  /** Folds anonymous types that came out identical to another type into one name. */
  dedupe(): void {
    const exported = new Set([...this.exportsBySchema.values()].map((entry) => entry.name));
    for (;;) {
      const bySignature = new Map<string, Array<string>>();
      for (const def of this.defs.values()) {
        if (def.kind === "newtype") continue;
        const { name: _name, module: _module, ...shape } = def;
        const signature = JSON.stringify(shape);
        bySignature.set(signature, [...(bySignature.get(signature) ?? []), def.name]);
      }
      const round = new Map<string, string>();
      for (const names of bySignature.values()) {
        if (names.length < 2) continue;
        const keep = [...names].sort(
          (a, b) =>
            Number(exported.has(b)) - Number(exported.has(a)) ||
            a.length - b.length ||
            a.localeCompare(b),
        )[0]!;
        for (const name of names) if (name !== keep && !exported.has(name)) round.set(name, keep);
      }
      if (round.size === 0) return;
      for (const name of round.keys()) this.defs.delete(name);
      for (const [from, to] of this.renames) this.renames.set(from, round.get(to) ?? to);
      for (const [from, to] of round) this.renames.set(from, to);
      const rewrite = (ty: string) => renameTypes(ty, round);
      for (const def of this.defs.values()) {
        if (def.kind === "struct")
          def.fields = def.fields.map((f) => ({ ...f, ty: rewrite(f.ty) }));
        if (def.kind === "tagged" || def.kind === "untagged") {
          def.variants = def.variants.map((v) => ({ ...v, ty: rewrite(v.ty) }));
        }
      }
    }
  }

  canonical(ty: string): string {
    return renameTypes(ty, this.renames);
  }
}

const renameTypes = (ty: string, renames: ReadonlyMap<string, string>) =>
  ty.replace(
    /(?<![\w:])([A-Z][A-Za-z0-9]*)\b/g,
    (match: string, name: string) => renames.get(name) ?? match,
  );

const decodingDefault = (wire: string, schema: SchemaLike): unknown => {
  try {
    const probe = Schema.toCodecJson(Schema.Struct({ [wire]: schema as Schema.Top }));
    const decoded = Schema.decodeUnknownSync(probe as never)({});
    const encoded: unknown = Schema.encodeSync(probe as never)(decoded);
    return typeof encoded === "object" && encoded !== null && wire in encoded
      ? (encoded as Record<string, unknown>)[wire]
      : undefined;
  } catch {
    return undefined;
  }
};
