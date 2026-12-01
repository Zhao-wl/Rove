// rove-indexer-cs：不走 MSBuild，直接解析 Unity 生成的 .csproj 构造 Roslyn 编译，
// 生成预计算的语义索引（定义/引用/关系），供 Rove 主进程内存映射查询。
// 用法: rove-indexer-cs --version（打印组件版本、协议区间与索引格式版本）
//       rove-indexer-cs <unity-project-dir> <out.idx> [--generators] [--report <report.json>]
//       [--io-concurrency N] [--max-active-files N] [--prefetch-mb N] [--bind-concurrency N] [--gc-every-files N]
//       [--soft-memory-mb N]
//       [--no-reconcile] [--diag <AssemblyName>] [--profile]

using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Xml.Linq;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;

namespace Rove.Indexer;

static class Program
{
    static readonly Stopwatch Total = Stopwatch.StartNew();
    static readonly Dictionary<string, double> Phases = new();
    /// 元数据视图生成的墙钟时间。它与写索引并行，计入 write_index，这里单独记录。
    static double metadataMs;

    const string Usage = "usage: rove-indexer-cs <project-dir> <out.idx> [--generators] [--report file] [--io-concurrency N] "
        + "[--max-active-files N] [--prefetch-mb N] [--bind-concurrency N] [--gc-every-files N] [--soft-memory-mb N] [--no-reconcile] [--diag asm] [--profile]";

    static int Main(string[] args)
    {
        // #35 常驻模式：stdin/stdout 上逐行的 JSON-RPC，见 Server.cs 与 docs/CS_INDEX_FORMAT.md「常驻模式与覆盖层」。
        if (args.Length > 0 && args[0] == "--serve") return Server.Run(args[1..]);
        if (args.Length > 0 && args[0] == "--self-test") return SelfTest.Run();
        // 组件自述：安装包的 component.json 由它生成（scripts/components/package-indexer.ps1），也方便手工排查。
        if (args.Length > 0 && args[0] == "--version") { Console.Out.WriteLine(ComponentInfo.Json()); return 0; }
        if (args.Length < 2) { Console.Error.WriteLine(Usage); return 2; }
        var root = Path.GetFullPath(args[0]);
        var outPath = Path.GetFullPath(args[1]);
        string? Value(string name)
        {
            int i = Array.IndexOf(args, name);
            return i >= 0 && i + 1 < args.Length ? args[i + 1] : null;
        }
        int? Int(string name)
        {
            if (Value(name) is not { } v) return null;
            if (int.TryParse(v, out int n) && n > 0) return n;
            throw new ArgumentException($"{name} expects a positive integer, got '{v}'");
        }
        if (args.Contains("--generators") && ComponentInfo.Trimmed)
        {
            // 默认不开启；trim 版里第三方生成器会因缺少 BCL 成员静默失败（生成 0 个文件），所以明确拒绝而不是悄悄少结果。
            Console.Error.WriteLine("--generators is not supported by the trimmed component package; use the untrimmed package (scripts/components/package-indexer.ps1 -NoTrim).");
            return 2;
        }
        var options = new IndexOptions
        {
            Generators = args.Contains("--generators"),
            DiagAssembly = Value("--diag"),
            Profile = args.Contains("--profile"),
        };
        options.IoConcurrency = Int("--io-concurrency") ?? options.IoConcurrency;
        options.MaxActiveFiles = Int("--max-active-files") ?? options.MaxActiveFiles;
        options.PrefetchBytes = (Int("--prefetch-mb") ?? (int)(options.PrefetchBytes >> 20)) * (1L << 20);
        options.BindConcurrency = Int("--bind-concurrency") ?? options.BindConcurrency;
        options.GcEveryFiles = Int("--gc-every-files") ?? options.GcEveryFiles;
        string? reportPath = Value("--report");
        bool reconcile = !args.Contains("--no-reconcile");
        return FullIndex(root, outPath, options, reportPath, reconcile, (Int("--soft-memory-mb") ?? 2200) * (1L << 20), null, printReport: true);
    }

    /// 一次全量索引（命令行与常驻模式的 `index` 消息共用）。`progress` 为空时进度行写 stderr。
    internal static int FullIndex(string root, string outPath, IndexOptions options, string? reportPath, bool reconcile,
        long softMemoryLimit, Action<int, int>? progress, bool printReport)
    {
        Total.Restart();
        Phases.Clear();
        using var sampler = new MemorySampler(options.Profile, softMemoryLimit);

        // 1. 解析 csproj
        var sw = Stopwatch.StartNew();
        Dictionary<string, ProjectInfo> projects;
        try { projects = LoadProjects(root, reconcile); }
        catch (InvalidDataException e) { Log(e.Message); return 1; }
        var configHash = ProjectConfigHash.Compute(root, projects.Values, options.Generators, reconcile);
        Phase("parse_csproj", sw);

        // 文件归属第一个列出它的项目（按项目路径序）；磁盘文件按最终的路径字节序预先编号。
        var (fileOwner, parseOpts) = Ownership(projects);
        string RelativePath(string fullPath) => Path.GetRelativePath(root, fullPath).Replace('\\', '/');
        var ordered = fileOwner.Keys.Select(f => (f, path: Encoding.UTF8.GetBytes(RelativePath(f)))).ToArray();
        Array.Sort(ordered, (a, b) => a.path.AsSpan().SequenceCompareTo(b.path));
        var fileIds = new Dictionary<string, uint>(ordered.Length, StringComparer.OrdinalIgnoreCase);
        for (int i = 0; i < ordered.Length; i++) fileIds[ordered[i].f] = (uint)i;

        var io = new SemaphoreSlim(options.IoConcurrency);
        var ctx = new IndexContext
        {
            Root = root,
            Options = options,
            Projects = projects,
            FileOwner = fileOwner,
            ParseOptions = parseOpts,
            FileIds = fileIds,
            Results = new FileResult?[ordered.Length],
            ProjectAssemblies = new HashSet<string>(projects.Values.Select(p => p.AssemblyName), StringComparer.Ordinal),
            Io = io,
            Prefetch = new FilePrefetcher(io, options.PrefetchBytes, options.IoConcurrency),
            NextGeneratedId = ordered.Length - 1,
            Progress = progress,
            Declarations = new(StringComparer.Ordinal),
        };

        // 2. 按依赖拓扑的流水线：读取、解析、编译、元数据镜像、绑定，项目完成即释放
        Pipeline.Run(ctx);
        Phase("index_projects", sw);
        if (options.Profile)
        {
            GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
            Log($"PROFILE retained after pipeline: {GC.GetTotalMemory(false) >> 20}MB (symbols {ctx.Symbols.Map.Count}, "
                + $"occurrences {ctx.Results.Sum(r => (long)(r?.Occs.Length ?? 0))})");
            sw.Restart();
        }
        Log($"files: {ctx.Results.Count(r => r != null)}, missing: {ctx.Missing}, symbols: {ctx.Symbols.Map.Count}, "
            + $"images: {Stats.Images} (+{Stats.ImageFailures} fallback)");
        foreach (var issue in Stats.GeneratorIssues.Distinct().Take(40)) Log($"generator: {issue}");
        if (options.DiagAssembly != null) return 0;

        // 3. 写索引。先把流水线留下的空闲堆还给系统，写入阶段的临时数组不再叠在上面。
        GC.Collect(2, GCCollectionMode.Aggressive, blocking: true, compacting: true);

        // 元数据视图（#34）与写索引的前几步（符号编号、出现位置打包，多为单线程）并行：流水线已释放各项目的编译，
        // 用缓存的 DLL 引用统一生成被引用到的外部类型。两边只读符号表；写入端在需要视图时才等待。
        var viewsTask = Task.Run(() =>
        {
            var watch = Stopwatch.StartNew();
            List<MetadataView> generated;
            try
            {
                generated = MetadataViews.Generate(ctx.Metadata,
                    ctx.MetadataRefs.OrderBy(kv => kv.Key, StringComparer.OrdinalIgnoreCase).Select(kv => kv.Value).OfType<MetadataReference>(),
                    ctx.Symbols, options.BindConcurrency);
            }
            catch (Exception e)
            {
                // 视图是附加数据：生成整体失败时照常写出源码索引，外部符号只是没有落点。
                MetadataViews.Warn($"metadata views failed: {e}");
                generated = [];
            }
            Log($"metadata views: {generated.Count} types from {ctx.Metadata.AssemblyCount} assemblies, "
                + $"{generated.Sum(v => (long)v.Text.Length) >> 10} K chars, warnings {MetadataViews.Warnings}, {watch.Elapsed.TotalSeconds:F1}s");
            metadataMs = Math.Round(watch.Elapsed.TotalMilliseconds);
            return (IReadOnlyList<MetadataView>)generated;
        });
        if (options.Profile) Log($"write: gc {sw.Elapsed.TotalSeconds:F1}s");
        IndexWriter.Verbose = options.Profile;
        var files = ctx.Results.OfType<FileResult>().Concat(ctx.Generated).ToArray();
        Array.Sort(files, (a, b) => a.Path.AsSpan().SequenceCompareTo(b.Path));
        long namesTotal = Stats.Names;
        var metadata = new MetadataStats();
        var stats = IndexWriter.Write(outPath, configHash, files, ctx.Symbols, ctx.Relations, () => viewsTask.Result, metadata);
        // #35：声明指纹旁路文件，供常驻模式判断“签名或可见性是否变化”（不属于索引格式，丢失时退回较弱的比较）。
        DeclarationTable.Write(outPath, ctx.Declarations!);
        Phase("write_index", sw);
        Phases["metadata_views_concurrent"] = metadataMs;
        sampler.Sample();

        var proc = Process.GetCurrentProcess();
        var gc = GC.GetGCMemoryInfo();
        var report = new
        {
            project = root,
            generators = options.Generators,
            projects = projects.Count,
            files = files.Length,
            missing_files = ctx.Missing,
            phases_ms = Phases,
            total_ms = Total.Elapsed.TotalMilliseconds,
            cpu_seconds = Math.Round(proc.TotalProcessorTime.TotalSeconds, 1),
            peak_working_set_mb = Math.Max(proc.PeakWorkingSet64, sampler.PeakWorkingSet) / 1048576.0,
            peak_gc_heap_mb = sampler.PeakHeap / 1048576.0,
            peak_gc_committed_mb = sampler.PeakCommitted / 1048576.0,
            thread_seconds = Stats.ThreadSeconds(),
            gc_collections = new[] { GC.CollectionCount(0), GC.CollectionCount(1), GC.CollectionCount(2) },
            gc_pause_percent = gc.PauseTimePercentage,
            soft_limit_collections = sampler.SoftLimitCollections,
            options = new
            {
                io_concurrency = options.IoConcurrency,
                max_active_files = options.MaxActiveFiles,
                prefetch_mb = options.PrefetchBytes >> 20,
                bind_concurrency = options.BindConcurrency,
                gc_every_files = options.GcEveryFiles,
            },
            read_bytes = Stats.ReadBytes,
            metadata_images = Stats.Images,
            metadata_image_fallbacks = Stats.ImageFailures,
            names = namesTotal,
            unresolved_names = Stats.UnresolvedNames,
            unresolved_ratio = namesTotal == 0 ? 0 : (double)Stats.UnresolvedNames / namesTotal,
            candidate_names = Stats.CandidateNames,
            operator_uses = Stats.OperatorUses,
            symbols = stats.symbols,
            occurrences = stats.occurrences,
            relations = stats.relations,
            index_bytes = stats.bytes,
            generated_trees = Stats.GeneratedTrees,
            generator_issues = Stats.GeneratorIssues.Distinct().Take(40).ToArray(),
            top_unresolved = Stats.Unresolved.OrderByDescending(kv => kv.Value).ThenBy(kv => kv.Key, StringComparer.Ordinal).Take(40).ToDictionary(kv => kv.Key, kv => kv.Value),
            metadata = metadata.Report(),
            unresolved_by_project = Stats.UnresolvedByProject.OrderByDescending(kv => kv.Value).ThenBy(kv => kv.Key, StringComparer.Ordinal).Take(20).ToDictionary(kv => kv.Key, kv => kv.Value),
        };
        var json = JsonSerializer.Serialize(report, new JsonSerializerOptions { WriteIndented = true, Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping });
        if (reportPath != null) File.WriteAllText(reportPath, json);
        if (printReport) Console.WriteLine(json);
        LastFullIndex = (files.Length, stats.symbols);
        return 0;
    }

    /// 最近一次全量索引的文件数与符号数（常驻模式的 `index` 回复用）。
    internal static (int files, long symbols) LastFullIndex;

    /// 解析根目录下的全部 csproj，按需与磁盘对齐（UnityProjectModel.Reconcile）。
    internal static Dictionary<string, ProjectInfo> LoadProjects(string root, bool reconcile)
    {
        var paths = Directory.GetFiles(root, "*.csproj");
        var projects = paths.Select(ParseCsproj).Where(p => p != null).Cast<ProjectInfo>()
            .ToDictionary(p => p.Path, StringComparer.OrdinalIgnoreCase);
        if (paths.Length > 0 && projects.Count == 0)
            throw new InvalidDataException("Unable to parse any project file in " + root);
        Log($"projects: {projects.Count}, source entries: {projects.Values.Sum(p => p.Sources.Length)}");
        if (reconcile)
        {
            var (added, removed) = UnityProjectModel.Reconcile(root, projects);
            Log($"reconcile with disk: +{added} files not in csproj, -{removed} listed but missing");
        }
        return projects;
    }

    /// 文件归属第一个列出它的项目（按项目路径序）；每个项目按自己的宏解析。
    internal static (Dictionary<string, string> fileOwner, Dictionary<string, CSharpParseOptions> parseOptions) Ownership(
        Dictionary<string, ProjectInfo> projects)
    {
        var fileOwner = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var parseOpts = new Dictionary<string, CSharpParseOptions>(StringComparer.OrdinalIgnoreCase);
        foreach (var p in projects.Values.OrderBy(p => p.Path, StringComparer.OrdinalIgnoreCase))
        {
            parseOpts[p.Path] = new CSharpParseOptions(p.LangVersion, DocumentationMode.None, SourceCodeKind.Regular, p.Defines);
            foreach (var s in p.Sources) fileOwner.TryAdd(s, p.Path);
        }
        return (fileOwner, parseOpts);
    }

    static void Phase(string name, Stopwatch sw)
    {
        Phases[name] = Math.Round(sw.Elapsed.TotalMilliseconds);
        Log($"[{name}] {sw.Elapsed.TotalSeconds:F1}s  ws={Environment.WorkingSet / 1048576}MB");
        sw.Restart();
    }

    /// 以共享模式读取（Unity 编辑器、杀毒软件可能正占用文件），失败短暂重试。
    internal static byte[]? ReadShared(string path)
    {
        for (int attempt = 0; attempt < 5; attempt++)
        {
            try
            {
                using var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                var buf = new byte[fs.Length];
                fs.ReadExactly(buf);
                return buf;
            }
            catch (FileNotFoundException) { return null; }
            catch (DirectoryNotFoundException) { return null; }
            catch (IOException) { Thread.Sleep(20 << attempt); }
        }
        Log($"unreadable (locked): {path}");
        return null;
    }

    static readonly long StartTimestamp = Stopwatch.GetTimestamp();
    internal static double Elapsed(long timestamp) => (double)(timestamp - StartTimestamp) / Stopwatch.Frequency;
    internal static void Log(string s) => Console.Error.WriteLine($"{Total.Elapsed.TotalSeconds,7:F1}s  {s}");

    internal static ProjectInfo? ParseCsproj(string path)
    {
        try
        {
            var dir = Path.GetDirectoryName(path)!;
            using var project = File.OpenRead(path);
            var doc = XDocument.Load(project);
            IEnumerable<XElement> E(string n) => doc.Descendants().Where(e => e.Name.LocalName == n);
            string Full(string p) => Path.GetFullPath(p, dir);
            string ProjectPath(string p)
            {
                var full = Full(p);
                // Disk enumeration inherits the workspace prefix. Match its spelling for project keys.
                if (OperatingSystem.IsWindows() && dir.StartsWith(@"\\?\", StringComparison.Ordinal)
                    && !full.StartsWith(@"\\?\", StringComparison.Ordinal) && !full.StartsWith(@"\\.\", StringComparison.Ordinal))
                    return full.StartsWith(@"\\", StringComparison.Ordinal) ? @"\\?\UNC\" + full[2..] : @"\\?\" + full;
                return full;
            }

            string? defines = E("DefineConstants")
                .FirstOrDefault(e => (e.Parent?.Attribute("Condition")?.Value ?? "").Contains("Debug"))?.Value
                ?? E("DefineConstants").FirstOrDefault()?.Value;
            var langStr = E("LangVersion").FirstOrDefault()?.Value ?? "latest";
            if (!LanguageVersionFacts.TryParse(langStr, out var lang)) lang = LanguageVersion.Latest;
            var unsafeStr = E("AllowUnsafeBlocks").FirstOrDefault()?.Value;
            return new ProjectInfo(
                Path.GetFullPath(path),
                E("AssemblyName").FirstOrDefault()?.Value ?? Path.GetFileNameWithoutExtension(path),
                E("Compile").Select(e => e.Attribute("Include")?.Value).OfType<string>().Where(s => s.EndsWith(".cs", StringComparison.OrdinalIgnoreCase)).Select(ProjectPath).ToArray(),
                E("Reference").Select(e => e.Element(e.Name.Namespace + "HintPath")?.Value).OfType<string>().Select(Full).ToArray(),
                E("ProjectReference").Select(e => e.Attribute("Include")?.Value).OfType<string>().Select(ProjectPath).ToArray(),
                E("Analyzer").Select(e => e.Attribute("Include")?.Value).OfType<string>().Select(Full).ToArray(),
                (defines ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries),
                lang,
                string.Equals(unsafeStr, "true", StringComparison.OrdinalIgnoreCase));
        }
        catch (Exception e) { Log($"bad csproj {path}: {e.Message}"); return null; }
    }
}
