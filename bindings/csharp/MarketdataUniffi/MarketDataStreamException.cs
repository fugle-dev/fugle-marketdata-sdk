// The exception the event-style WebSocket clients hand to OnException:
// core's ErrorInfo wrapped in a .NET exception.
using System;
using System.Collections.Generic;

namespace FugleMarketData
{
    /// <summary>
    /// A streaming error reported through
    /// <see cref="WebsocketClient.FugleWebsocketClient.OnException"/>.
    /// Wraps the unified <see cref="ErrorInfo"/>
    /// (code, source kind, message); <see cref="Exception.Message"/> is
    /// <c>Info.Message</c>.
    /// </summary>
    public sealed class MarketDataStreamException : Exception
    {
        /// <summary>The unified error info (code, source kind, message).</summary>
        public ErrorInfo Info { get; }

        /// <summary>Wrap an error info.</summary>
        public MarketDataStreamException(ErrorInfo info)
            : base(MarketDataExceptionExtensions.MessageText(
                nameof(MarketDataStreamException), info ?? throw new ArgumentNullException(nameof(info)), null))
        {
            Info = info;
        }

        /// <summary>
        /// The server rejected the credentials: code 2002 (AUTH), message
        /// "Authenticate Failed!" as FubonNeo phrased it.
        /// </summary>
        internal static MarketDataStreamException AuthenticateFailed() =>
            new MarketDataStreamException(new ErrorInfo(
                Code: 2002,
                SourceKind: ErrorSourceKind.Auth,
                Message: "Authenticate Failed!",
                Status: null,
                Body: null,
                RequestId: null,
                Headers: new Dictionary<string, string>()
            ));
    }
}
