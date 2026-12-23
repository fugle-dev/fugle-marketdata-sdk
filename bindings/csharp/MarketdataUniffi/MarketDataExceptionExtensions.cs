// Extension methods bridging the flat generated MarketDataException hierarchy
// to the unified cross-language ErrorInfo (#81).
using System;

namespace FugleMarketData
{
    /// <summary>
    /// Extension methods for <see cref="MarketDataException"/>.
    /// </summary>
    public static class MarketDataExceptionExtensions
    {
        /// <summary>
        /// The unified cross-language error info (code, source kind, message,
        /// HTTP details) carried by every generated
        /// <see cref="MarketDataException"/> variant.
        /// </summary>
        /// <param name="ex">The exception to read the info from</param>
        /// <returns>The error info</returns>
        /// <exception cref="ArgumentException">
        /// If <paramref name="ex"/> is a variant this SDK version does not
        /// know about (should not happen: every generated variant carries
        /// an `info` field as of 0.2.0-rc.2)
        /// </exception>
        public static ErrorInfo GetInfo(this MarketDataException ex)
        {
            switch (ex)
            {
                case MarketDataException.ConnectionException e:
                    return e.info;
                case MarketDataException.AuthException e:
                    return e.info;
                case MarketDataException.RateLimitException e:
                    return e.info;
                case MarketDataException.InvalidSymbol e:
                    return e.info;
                case MarketDataException.ParseException e:
                    return e.info;
                case MarketDataException.TimeoutException e:
                    return e.info;
                case MarketDataException.WebSocketException e:
                    return e.info;
                case MarketDataException.ClientClosed e:
                    return e.info;
                case MarketDataException.ConfigException e:
                    return e.info;
                case MarketDataException.ApiException e:
                    return e.info;
                case MarketDataException.Other e:
                    return e.info;
                default:
                    throw new ArgumentException(
                        $"Unknown MarketDataException variant: {ex.GetType()}",
                        nameof(ex));
            }
        }

        /// <summary>
        /// <see cref="Exception.Message"/> of a generated exception:
        /// <see cref="ErrorInfo.Message"/>, or without one the exception's
        /// own <c>msg</c>, or its name (#492). Called by the constructors, see
        /// scripts/patch-csharp-bindings.py.
        /// </summary>
        internal static string MessageText(string name, ErrorInfo? info, string? msg)
        {
            var message = info?.Message;
            if (!string.IsNullOrEmpty(message))
            {
                return message!;
            }
            return string.IsNullOrEmpty(msg) ? name : msg!;
        }
    }
}
