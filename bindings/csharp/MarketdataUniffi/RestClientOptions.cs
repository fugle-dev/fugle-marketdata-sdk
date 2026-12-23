// Options class for configuring FugleMarketData.RestClient
using System;

namespace FugleMarketData
{
    /// <summary>
    /// Configuration options for constructing a RestClient.
    /// Exactly one non-empty authentication method must be provided; an empty
    /// or whitespace-only value counts as not provided.
    /// </summary>
    public class RestClientOptions
    {
        /// <summary>
        /// API key authentication (optional).
        /// Provide exactly one of: ApiKey, BearerToken, or SdkToken.
        /// </summary>
        public string? ApiKey { get; set; }

        /// <summary>
        /// Bearer token authentication (optional).
        /// Provide exactly one of: ApiKey, BearerToken, or SdkToken.
        /// </summary>
        public string? BearerToken { get; set; }

        /// <summary>
        /// SDK token authentication (optional).
        /// Provide exactly one of: ApiKey, BearerToken, or SdkToken.
        /// </summary>
        public string? SdkToken { get; set; }

        /// <summary>
        /// Custom base URL for API endpoints (optional).
        /// If not provided, uses the default Fugle MarketData API URL.
        /// </summary>
        /// <remarks>
        /// Pass the host and path prefix only — a version segment such as
        /// "/v1.0" is rejected.
        /// </remarks>
        public string? BaseUrl { get; set; }

        /// <summary>
        /// An extra root CA to trust, as the bytes of a PEM file (optional),
        /// for a server whose certificate a private CA issued. The operating
        /// system's trust store still applies. Bytes without a valid PEM
        /// certificate (a DER file, say) are error code 1004,
        /// thrown by the client's constructor.
        /// </summary>
        public byte[]? TlsRootCertPem { get; set; }

        /// <summary>
        /// Turn off ALL TLS verification: chain, host name and expiry
        /// (default: false). For development and testing only: anyone on the
        /// network path can then read and change the traffic, your credential
        /// included. Prefer <see cref="TlsRootCertPem"/>, which this ignores.
        /// </summary>
        public bool TlsAcceptInvalidCerts { get; set; }

        /// <summary>
        /// How long a request may take in all, in milliseconds (default:
        /// 30000 when null): from the call to the last byte of the response,
        /// with the host name lookup, a proxy, redirects and the automatic
        /// resend. A request that takes longer fails with error code 3001. 0 is
        /// error code 1004, thrown by the client's constructor.
        /// </summary>
        public ulong? RequestTimeoutMs { get; set; }
    }
}
