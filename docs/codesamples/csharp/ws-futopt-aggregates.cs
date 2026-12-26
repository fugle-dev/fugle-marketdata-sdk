using System;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;

using var client = new WebSocketClient("YOUR_API_KEY", new PrintListener(), WebSocketEndpoint.FutOpt);
await client.ConnectAsync();
await client.SubscribeAsync("aggregates", "TXF1!");

// Runs until you stop it (Ctrl+C).
await Task.Delay(Timeout.Infinite);

class PrintListener : IWebSocketListener
{
    public void OnMessage(StreamMessage message) => Console.WriteLine(message.Raw);
    public void OnError(ErrorInfo error) => Console.Error.WriteLine($"Error {error.Code}: {error.Message}");
    public void OnConnected() { }
    public void OnAuthenticated(string? dataJson) { }
    public void OnUnauthenticated(string? dataJson) { }
    public void OnDisconnected(bool willReconnect) { }
    public void OnReconnecting(uint attempt) { }
    public void OnReconnectFailed(uint attempts) { }
    public void OnMessagesDropped(ulong count) { }
}
