using System.Collections.Concurrent;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace Rove.Indexer;

/// 一个项目里语法树到文件号与坐标的映射，以及这个编译内的 ISymbol → 符号记录缓存。
/// 缓存只在项目存活期间有效：项目绑定完连同编译一起释放。
sealed class ProjectBinder(IndexContext ctx, CSharpCompilation comp,
    Dictionary<SyntaxTree, (uint id, Utf8Coordinates coordinates)> treeFiles)
{
    readonly ConcurrentDictionary<ISymbol, SymRec> _cache = new(ReferenceEqualityComparer.Instance);
    /// 本项目里已登记过元数据视图的最外层外部类型。
    readonly ConcurrentDictionary<INamedTypeSymbol, byte> _noted = new(ReferenceEqualityComparer.Instance);
    readonly string _assembly = comp.AssemblyName ?? "";
    /// #35 常驻模式：每个声明（规范化后的符号与它的记录）回调一次，用于声明指纹与关系归属。
    public Action<ISymbol, SymRec>? Declared;

    /// 符号的规范键（不创建记录）。
    public SymbolKey KeyOf(ISymbol s) => ctx.Symbols.Canonical(Key(Symbols.Norm(s)));

    /// 符号的记录（规范化后），不存在时创建。#35 用它给关系的两端取键。
    public SymRec Record(ISymbol s)
    {
        s = Symbols.Norm(s);
        GetSym(s);
        return _cache[s];
    }

    public FileResult Bind(SyntaxTree tree, uint id, byte[] path, ulong hash)
    {
        long start = Stats.Now();
        var model = comp.GetSemanticModel(tree);
        var text = tree.GetText();
        var coordinates = treeFiles[tree].coordinates;
        var occs = new List<Occ>();
        long names = 0, unres = 0, cand = 0;
        void Add(TextSpan span, ISymbol sym, Role role, UsageRecord usage = default)
        {
            var symId = GetSym(sym);
            var line = text.Lines.GetLineFromPosition(span.Start);
            uint begin = coordinates.ByteOffset(span.Start);
            occs.Add(new Occ
            {
                Line = (uint)line.LineNumber,
                Col = begin - coordinates.ByteOffset(line.Start),
                Len = coordinates.ByteOffset(span.End) - begin,
                Sym = symId,
                Role = (ushort)role, Usage = usage,
            });
        }
        void Unresolved(SimpleNameSyntax name)
        {
            unres++;
            Stats.Unresolved.AddOrUpdate(name.Identifier.ValueText, 1, (_, v) => v + 1);
        }

        var root = tree.GetRoot();
        foreach (var node in root.DescendantNodes())
        {
            if (node is SimpleNameSyntax name)
            {
                if (name.IsVar || name.IsUnmanaged || name.IsNotNull || name.IsNint || name.IsNuint
                    || name.Identifier.ValueText == "nameof" && name.Parent is InvocationExpressionSyntax) continue;
                names++;
                long t = Stats.Now();
                var info = model.GetSymbolInfo(name);
                Stats.Add(ref Stats.SymbolInfo, t);
                var sym = info.Symbol;
                var role = Role.Ref;
                if (sym == null && info.CandidateSymbols.Length > 0) { sym = info.CandidateSymbols[0]; role |= Role.Candidate; cand++; }
                if (sym == null)
                {
                    // 命名空间声明中的名字、未知特性目标等
                    var t2 = model.GetTypeInfo(name).Type;
                    if (t2 is { TypeKind: not TypeKind.Error }) sym = t2;
                }
                if (sym == null) { Unresolved(name); continue; }
                sym = Symbols.Norm(sym);
                if (sym is IMethodSymbol { MethodKind: MethodKind.Constructor } ctor) sym = ctor.ContainingType; // new Foo() / [Foo] 计为类型引用
                if (sym is IErrorTypeSymbol) { Unresolved(name); continue; }
                Add(name.Identifier.Span, sym, role, role == Role.Ref
                    ? Classify(name, sym, model) : default);
            }
            else if (Symbols.DeclIdentifier(node) is { } tok && tok.Span.Length > 0)
            {
                long t = Stats.Now();
                var ds = model.GetDeclaredSymbol(node);
                Stats.Add(ref Stats.DeclaredSymbol, t);
                if (ds == null) continue;
                ds = Symbols.Norm(ds);
                Add(tok.Span, ds, Role.Def);
                if (ctx.Declarations is { } declarations && Fingerprints.IsSurface(ds) && _cache[ds].Key.Text is { } declared)
                    declarations.TryAdd(declared, Fingerprints.Of(ds));
                Declared?.Invoke(ds, _cache[ds]);
                if (ds is IParameterSymbol p && p.ContainingSymbol?.GetDocumentationCommentId() is { } owner
                    && Key(p) is { Text: null } local)
                    ctx.Symbols.RegisterSourceParameter(_assembly + "|" + owner, p.Ordinal, local);
                t = Stats.Now();
                Symbols.CollectRelations(ds, ctx.Relations, s => ctx.Symbols.Canonical(Key(s)));
                // Resident mode emits this relation with the declaration's overlay segment.
                if (Declared is null && Symbols.DeclaredType(ds) is { } type)
                {
                    var target = Record(type);
                    ctx.Relations.Add((_cache[ds].Key, target.Key, RelKind.DeclaredType));
                }
                Stats.Add(ref Stats.Relations, t);
            }
            else if (Symbols.UseToken(node) is { } use)
            {
                // #212：用户定义的运算符与索引器在使用处的出现位置。语法上过不了筛的节点压根不查语义，
                // 过了筛的大多是内建运算符，绑定后再按符号种类丢掉。
                long t = Stats.Now();
                var info = model.GetSymbolInfo(node);
                Stats.Add(ref Stats.SymbolInfo, t);
                var sym = info.Symbol;
                var role = Role.Ref;
                if (sym == null && info.CandidateSymbols.Length > 0) { sym = info.CandidateSymbols[0]; role |= Role.Candidate; }
                if (!Symbols.IsUserDefinedOperatorOrIndexer(sym)) continue;
                Interlocked.Increment(ref Stats.OperatorUses);
                Add(use.Span, Symbols.Norm(sym!), role);
            }
        }

        Interlocked.Add(ref Stats.Names, names);
        Interlocked.Add(ref Stats.UnresolvedNames, unres);
        Interlocked.Add(ref Stats.CandidateNames, cand);
        if (unres > 0) Stats.UnresolvedByProject.AddOrUpdate(_assembly, (int)unres, (_, v) => v + (int)unres);
        var result = new FileResult
        {
            TempId = id, Path = path, Hash = hash, Occs = occs.ToArray(), Inactive = InactiveLines(root, text),
        };
        Stats.Add(ref Stats.BindTotal, start);
        return result;
    }

    UsageRecord Classify(SimpleNameSyntax name, ISymbol symbol, SemanticModel model)
    {
        if (symbol is ITypeSymbol) return new(null, Usage.Type);
        ExpressionSyntax expression = name;
        if (name.Parent is MemberAccessExpressionSyntax member && member.Name == name) expression = member;
        if (name.Parent is MemberBindingExpressionSyntax binding) expression = binding;
        while (expression.Parent is ParenthesizedExpressionSyntax parens) expression = parens;
        if (symbol is IMethodSymbol)
        {
            if (expression.Parent is not InvocationExpressionSyntax call || call.Expression != expression)
                return new(null, Usage.MethodGroup);
            if (model.GetSymbolInfo(call).Symbol is not IMethodSymbol target ||
                !SymbolEqualityComparer.Default.Equals(Symbols.Norm(target), symbol)) return default;
            var caller = model.GetEnclosingSymbol(name.SpanStart) as IMethodSymbol;
            return new(caller is null ? null : (uint)GetSym(Symbols.Norm(caller)), Usage.Invocation);
        }
        if (symbol is not (IFieldSymbol or ILocalSymbol or IParameterSymbol or IPropertySymbol or IEventSymbol))
            return default;
        while (expression.Parent is ArgumentSyntax { Parent: TupleExpressionSyntax tuple }) expression = tuple;
        var kind = expression.Parent switch
        {
            AssignmentExpressionSyntax a when a.Left == expression =>
                a.IsKind(SyntaxKind.SimpleAssignmentExpression) ? Usage.Write : Usage.ReadWrite,
            ArgumentSyntax a when a.RefKindKeyword.IsKind(SyntaxKind.OutKeyword) => Usage.Write,
            ArgumentSyntax a when a.RefKindKeyword.IsKind(SyntaxKind.RefKeyword) => Usage.ReadWrite,
            PrefixUnaryExpressionSyntax p when p.IsKind(SyntaxKind.PreIncrementExpression)
                || p.IsKind(SyntaxKind.PreDecrementExpression) => Usage.ReadWrite,
            PostfixUnaryExpressionSyntax p when p.IsKind(SyntaxKind.PostIncrementExpression)
                || p.IsKind(SyntaxKind.PostDecrementExpression) => Usage.ReadWrite,
            _ => Usage.Read,
        };
        return new(null, kind);
    }

    int GetSym(ISymbol s)
    {
        if (_cache.TryGetValue(s, out var cached)) return cached.Id;
        long t = Stats.Now();
        var key = Key(s, out var parameterFallback);
        bool inSource = s.Locations.Any(l => l.IsInSource);
        bool external = !inSource && s.Kind != SymbolKind.Namespace && s.ContainingAssembly is { } asm
            && !ctx.ProjectAssemblies.Contains(asm.Name);
        bool collisionProne = key.Text is { } text && (text[0] == '?' || s is INamedTypeSymbol { IsAnonymousType: true }
            || s.ContainingType is { IsAnonymousType: true } or { IsTupleType: true });
        SymRec Create(SymbolKey k) => new()
        {
            Key = k, Name = s.Name, Display = Symbols.SafeDisplay(s), Kind = (byte)s.Kind, InSource = inSource,
            ContainerKey = s.ContainingSymbol is { } c && c.Kind != SymbolKind.Namespace && c.Kind != SymbolKind.Assembly
                && c.Kind != SymbolKind.NetModule ? ctx.Symbols.Canonical(Key(Symbols.Norm(c))) : null,
            ParameterFallback = parameterFallback,
            External = external,
        };
        var rec = ctx.Symbols.GetOrAdd(key, Create, collisionProne, inSource);
        _cache.TryAdd(s, rec);
        Stats.Add(ref Stats.SymbolKey, t);
        if (external) NoteExternal(s);
        return rec.Id;
    }

    /// 外部类型与成员：登记其最外层类型，写索引前统一生成元数据视图（#34）。
    /// 类型链上的每一层也放进符号表，视图里的嵌套类型与成员才能沿容器找到所在的视图。
    void NoteExternal(ISymbol s)
    {
        // 外部成员的参数（命名实参）：顺带把所属成员放进符号表，视图里才会写出它的签名行与参数位置（#126）。
        if (s is IParameterSymbol p)
        {
            var reduced = p.ContainingSymbol is IMethodSymbol { ReducedFrom: { } r } ? r : p.ContainingSymbol;
            if (reduced?.OriginalDefinition is { } declaring
                && declaring.Kind is SymbolKind.Method or SymbolKind.Property) GetSym(declaring);
            return;
        }
        if (s.Kind is not (SymbolKind.NamedType or SymbolKind.Method or SymbolKind.Property or SymbolKind.Field or SymbolKind.Event)) return;
        var type = (s as INamedTypeSymbol ?? s.ContainingType)?.OriginalDefinition;
        if (type == null || type.TypeKind == TypeKind.Error) return;
        for (var t = s is INamedTypeSymbol ? type.ContainingType : type; t != null; t = t.ContainingType) GetSym(t.OriginalDefinition);
        var outer = type;
        while (outer.ContainingType != null) outer = outer.ContainingType.OriginalDefinition;
        if (!_noted.TryAdd(outer, 0)) return;
        if (comp.GetMetadataReference(outer.ContainingAssembly) is not PortableExecutableReference { FilePath: not null } reference) return;
        var name = outer.ContainingNamespace is { IsGlobalNamespace: false } ns ? ns.ToDisplayString() + "." + outer.MetadataName : outer.MetadataName;
        ctx.Metadata.Note(outer.ContainingAssembly, reference, name);
    }

    SymbolKey Key(ISymbol s) => Key(s, out _);

    /// 符号的全局唯一键：可跨编译稳定（同一源符号被不同项目引用时得到相同键）。
    SymbolKey Key(ISymbol s, out string? parameterFallback)
    {
        parameterFallback = null;
        if (s is INamespaceSymbol ns) return SymbolKey.Global("N:" + ns.ToDisplayString());
        var id = s.Kind switch
        {
            SymbolKind.Local or SymbolKind.Parameter or SymbolKind.RangeVariable or SymbolKind.Label or SymbolKind.TypeParameter => null,
            SymbolKind.Method when s is IMethodSymbol { MethodKind: MethodKind.LocalFunction or MethodKind.AnonymousFunction } => null,
            _ => s.GetDocumentationCommentId(),
        };
        if (id != null) return SymbolKey.Global((s.ContainingAssembly?.Name ?? "") + "|" + id);

        var loc = s.Locations.FirstOrDefault(l => l.IsInSource);
        if (loc?.SourceTree is { } tree && treeFiles.TryGetValue(tree, out var file))
        {
            // 单参数 lambda 的起点也是参数名的起点。用箭头作为 lambda 自己的声明位置。
            int offset = s is IMethodSymbol { MethodKind: MethodKind.AnonymousFunction }
                ? s.DeclaringSyntaxReferences.FirstOrDefault()?.GetSyntax() switch
                {
                    SimpleLambdaExpressionSyntax lambda => lambda.ArrowToken.SpanStart,
                    ParenthesizedLambdaExpressionSyntax lambda => lambda.ArrowToken.SpanStart,
                    AnonymousMethodExpressionSyntax method => method.DelegateKeyword.SpanStart,
                    _ => loc.SourceSpan.Start,
                }
                : loc.SourceSpan.Start;
            return SymbolKey.Local(file.id, file.coordinates.ByteOffset(offset));
        }

        var fallback = $"?{s.Kind}:{s.ToDisplayString()}";
        // 没有源码位置的参数（命名实参指向的方法参数）按"所属成员 + 序号"取键。
        if (s is IParameterSymbol p && OwnerOf(p) is { } owner)
        {
            // 依赖项目以元数据镜像提供，参数在本次索引里另有源码声明：延迟键，写索引时回指那个声明。
            if (ctx.ProjectAssemblies.Contains(owner.assembly))
            {
                parameterFallback = fallback;
                return SymbolKey.Global("\u0001" + owner.assembly + "|" + owner.ownerId + "#" + owner.ordinal);
            }
            // 外部程序集的参数：键直接对应元数据视图里签名行上的参数名（#126）。
            return SymbolKey.Global(ParameterKey(owner.assembly, owner.ownerId, owner.ordinal));
        }
        return SymbolKey.Global(fallback);
    }

    /// 参数所属成员的程序集名、文档注释 ID 与参数在其中的序号；取不到文档注释 ID（lambda、局部函数）时为 null。
    internal static (string assembly, string ownerId, int ordinal)? OwnerOf(IParameterSymbol p)
    {
        if (p.ContainingSymbol is not { } owner) return null;
        int ordinal = p.Ordinal;
        // 扩展方法以实例形式调用时，参数属于约简后的方法，序号不含 this
        if (owner is IMethodSymbol { ReducedFrom: { } reducedFrom }) { owner = reducedFrom; ordinal++; }
        owner = owner.OriginalDefinition;
        return owner.ContainingAssembly?.Name is { } asm && owner.GetDocumentationCommentId() is { } ownerId
            ? (asm, ownerId, ordinal) : null;
    }

    /// 外部参数的全局键。文档注释 ID 里不会出现 '#'，所以不会和成员键相撞。
    internal static string ParameterKey(string assembly, string ownerId, int ordinal) =>
        assembly + "|" + ownerId + "#" + ordinal;

    /// 不生效的预处理区域。DisabledTextTrivia 只出现在预处理指令所在的前导 trivia 里，
    /// 所以沿指令链找，不必遍历整棵树的 trivia。
    static (uint start, uint end)[] InactiveLines(SyntaxNode root, SourceText text)
    {
        if (!root.ContainsDirectives) return [];
        var result = new List<(uint start, uint end)>();
        var lines = text.Lines;
        SyntaxToken last = default;
        for (var d = root.GetFirstDirective(); d != null; d = d.GetNextDirective())
        {
            var token = d.ParentTrivia.Token;
            if (token == last) continue;
            last = token;
            foreach (var trivia in token.LeadingTrivia)
            {
                if (trivia.RawKind != (int)SyntaxKind.DisabledTextTrivia || trivia.Span.IsEmpty) continue;
                uint start = (uint)lines.IndexOf(trivia.SpanStart);
                uint end = (uint)lines.IndexOf(trivia.Span.End - 1) + 1;
                if (result.Count > 0 && start <= result[^1].end)
                    result[^1] = (result[^1].start, Math.Max(result[^1].end, end));
                else
                    result.Add((start, end));
            }
        }
        return result.ToArray();
    }
}
