// Listener callbacks still arrive after the garbage collector has moved
// objects (#517). When they do not, the process dies with SIGSEGV, which no
// test framework can report, so this is a program of its own:
//
//     dotnet run -f net6.0                 # the netstandard2.0 build
//     dotnet run -f net8.0 -- collectible  # in an unloadable AssemblyLoadContext
//
// It needs the native library on the loader path. Statics move only in these
// two cases: .NET 8 and later do not move those of an ordinary program.
using System;
using System.IO;
using System.Reflection;
using System.Runtime;
using System.Runtime.InteropServices;
using System.Runtime.Loader;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;
using MarketdataUniffi.Tests;

public static class Program
{
    private const int Rounds = 5;
    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(10);

    public static async Task<int> Main(string[] args)
    {
        var collectible = args.Length == 1 && args[0] == "collectible";
        if (args.Length > 0 && !collectible)
        {
            Console.Error.WriteLine("usage: ListenerGcTest [collectible]");
            return 2;
        }
        Console.WriteLine($"{RuntimeInformation.FrameworkDescription}{(collectible ? ", collectible" : "")}");
        if (!collectible)
        {
            await Run();
        }
        else
        {
            // This same program again, with its own copy of the library.
            var copy = new CollectibleContext().LoadFromAssemblyPath(typeof(Program).Assembly.Location);
            await (Task)copy.GetType(nameof(Program))!.GetMethod(nameof(Run))!.Invoke(null, null)!;
        }
        Console.WriteLine("OK");
        return 0;
    }

    public static async Task Run()
    {
        // Garbage below the library's statics, so that compacting moves them.
        var garbage = new byte[20_000][];
        for (var i = 0; i < garbage.Length; i++) garbage[i] = new byte[100];

        using var server = new WebSocketLoopbackServer();
        var listener = new Listener();
        using var client = new WebSocketClient(new WebSocketClientOptions { ApiKey = "the-key", BaseUrl = server.Url }, listener);
        GC.KeepAlive(garbage);
        garbage = null;
        await client.ConnectAsync().WaitAsync(Limit);

        for (var round = 0; round < Rounds; round++)
        {
            GCSettings.LargeObjectHeapCompactionMode = GCLargeObjectHeapCompactionMode.CompactOnce;
            GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
            // Overwrite what the statics left behind.
            for (var i = 0; i < 200_000; i++) Array.Fill(new byte[100], (byte)0xAA);

            await server.SendToAll("{\"event\":\"data\",\"channel\":\"trades\",\"data\":{\"symbol\":\"2330\"}}");
            if (!await listener.Message.WaitAsync(Limit)) throw new Exception($"round {round}: no message");
        }
        await client.DisconnectAsync().WaitAsync(Limit);
    }

    private sealed class CollectibleContext : AssemblyLoadContext
    {
        public CollectibleContext() : base(isCollectible: true) { }

        // Without this the library would come from the default context.
        protected override Assembly? Load(AssemblyName name)
        {
            var path = Path.Combine(AppContext.BaseDirectory, name.Name + ".dll");
            return File.Exists(path) ? LoadFromAssemblyPath(path) : null;
        }
    }

    private sealed class Listener : IWebSocketListener
    {
        public SemaphoreSlim Message { get; } = new(0);

        public void OnMessage(StreamMessage message)
        {
            if (message.Event == "data") Message.Release();
        }

        public void OnConnected() { }
        public void OnAuthenticated(string? dataJson) { }
        public void OnUnauthenticated(string? dataJson) { }
        public void OnDisconnected(bool willReconnect) { }
        public void OnError(ErrorInfo error) => Console.Error.WriteLine($"OnError: {error.Code} {error.Message}");
        public void OnReconnecting(uint attempt) { }
        public void OnReconnectFailed(uint attempts) { }
        public void OnMessagesDropped(ulong count) { }
    }
}
