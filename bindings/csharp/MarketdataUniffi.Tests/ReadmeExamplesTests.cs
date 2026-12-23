using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;

namespace MarketdataUniffi.Tests;

/// <summary>
/// Every <c>csharp</c> block of README.md compiles on its own, as the
/// Program.cs of a new console project would (#443). Listings that are not
/// programs, such as method signatures, are <c>text</c> blocks.
/// </summary>
[TestClass]
public class ReadmeExamplesTests
{
    /// <summary>What <c>dotnet new console</c> turns on with ImplicitUsings.</summary>
    private const string ImplicitUsings = """
        global using System;
        global using System.Collections.Generic;
        global using System.IO;
        global using System.Linq;
        global using System.Net.Http;
        global using System.Threading;
        global using System.Threading.Tasks;
        """;

    // The runtime's assemblies and the package, by its own name: the package
    // shows its internals to MarketdataUniffi.Tests, but not to a README reader.
    private static readonly MetadataReference[] References =
        ((string)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES")!)
            .Split(Path.PathSeparator)
            .Where(path => Path.GetDirectoryName(path) == Path.GetDirectoryName(typeof(object).Assembly.Location))
            .Append(typeof(FugleMarketData.RestClient).Assembly.Location)
            .Select(path => (MetadataReference)MetadataReference.CreateFromFile(path))
            .ToArray();

    public static IEnumerable<object[]> Examples()
    {
        var readme = File.ReadAllText(ReadmePath()).Replace("\r\n", "\n");
        foreach (Match block in Regex.Matches(readme, "^```csharp\n(.*?)^```$", RegexOptions.Multiline | RegexOptions.Singleline))
        {
            var line = readme.Take(block.Index).Count(c => c == '\n') + 1;
            yield return new object[] { line, block.Groups[1].Value };
        }
    }

    public static string ExampleName(System.Reflection.MethodInfo _, object[] data) => $"README.md line {data[0]}";

    [TestMethod]
    [DynamicData(nameof(Examples), DynamicDataSourceType.Method, DynamicDataDisplayName = nameof(ExampleName))]
    public void Example_Compiles(int line, string code)
    {
        var errors = Compile(code);
        Assert.AreEqual(0, errors.Length, $"README.md line {line}:\n{string.Join("\n", errors)}");
    }

    /// <summary>A fence <see cref="Examples"/> does not match would leave its example uncompiled.</summary>
    [TestMethod]
    public void EveryFence_IsOneExamplesReads()
    {
        var errors = FenceErrors(File.ReadAllText(ReadmePath()));
        Assert.AreEqual(0, errors.Count, string.Join("\n", errors));
    }

    [DataTestMethod]
    [DataRow("```cs\nvar a = 1;\n```")]
    [DataRow("```C#\nvar a = 1;\n```")]
    [DataRow("```csharp \nvar a = 1;\n```")]
    [DataRow("```\nvar a = 1;\n```")]
    [DataRow("````csharp\nvar a = 1;\n````")]
    [DataRow("~~~csharp\nvar a = 1;\n~~~")]
    [DataRow("   ```csharp\n   var a = 1;\n   ```")]
    [DataRow("- ```csharp\n  var a = 1;\n  ```")]
    [DataRow("```csharp\nvar a = 1;\n``` ")]
    [DataRow("```csharp\nvar a = 1;")]
    public void FenceErrors_ReportsAFenceExamplesWouldMiss(string markdown)
    {
        Assert.AreNotEqual(0, FenceErrors("Text\n\n" + markdown + "\n").Count);
    }

    [TestMethod]
    public void Compile_ReportsAnInternalType()
    {
        var errors = Compile("var e = new uniffi.marketdata_uniffi.PanicException(\"x\");");
        Assert.IsTrue(errors.Any(e => e.Contains("CS0122")), string.Join("\n", errors));
    }

    /// <summary>
    /// The lines with a fence that is not, unindented and with nothing after
    /// it, an opening <c>csharp</c>, <c>text</c> or <c>bash</c> one or a bare
    /// closing one.
    /// </summary>
    private static List<string> FenceErrors(string markdown)
    {
        var errors = new List<string>();
        var open = false;
        var number = 0;
        foreach (var line in markdown.Replace("\r\n", "\n").Split('\n'))
        {
            number++;
            if (!line.Contains("```") && !line.Contains("~~~")) continue;
            if (!(open ? line == "```" : line is "```csharp" or "```text" or "```bash"))
                errors.Add($"line {number}: `{line}` is not {(open ? "a closing ``` fence" : "a csharp, text or bash fence")}");
            open = !open;
        }
        if (open) errors.Add("the last fence is not closed");
        return errors;
    }

    private static string[] Compile(string code)
    {
        var options = new CSharpParseOptions(LanguageVersion.CSharp12);
        return CSharpCompilation.Create(
                "ReadmeExample",
                new[] { CSharpSyntaxTree.ParseText(ImplicitUsings, options), CSharpSyntaxTree.ParseText(code, options) },
                References,
                new CSharpCompilationOptions(OutputKind.ConsoleApplication, nullableContextOptions: NullableContextOptions.Enable))
            .GetDiagnostics()
            .Where(d => d.Severity == DiagnosticSeverity.Error)
            .Select(d => d.ToString())
            .ToArray();
    }

    private static string ReadmePath()
    {
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir != null; dir = dir.Parent)
        {
            if (File.Exists(Path.Combine(dir.FullName, "FugleMarketData.sln")))
                return Path.Combine(dir.FullName, "README.md");
        }
        throw new FileNotFoundException("no FugleMarketData.sln above " + AppContext.BaseDirectory);
    }
}
