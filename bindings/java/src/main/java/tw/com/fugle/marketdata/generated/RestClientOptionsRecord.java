package tw.com.fugle.marketdata.generated;


import java.util.List;
import java.util.Map;
import java.nio.ByteBuffer;
import java.util.Objects;
/**
 * Options of a REST client for [`new_rest_client_with_options`]. Leaving one
 * unset keeps its default.
 */
public class RestClientOptionsRecord {
    /**
     * Custom base URL: the host and path prefix, without a version segment
     */
    private String baseUrl;
    /**
     * TLS customization
     */
    private TlsConfigRecord tls;
    /**
     * How long a request may take in all, in milliseconds (default: 30000):
     * from the call to the last byte of the response, with the host name
     * lookup, a proxy, redirects and the automatic resend. A request that
     * takes longer fails with a `TimeoutError` (code 3001). 0 is a
     * `ConfigError` (code 1004). The value is unsigned: a negative number,
     * which C++ and Java let you pass, becomes a very long timeout.
     */
    private Long requestTimeoutMs;

    public RestClientOptionsRecord(
        String baseUrl, 
        TlsConfigRecord tls, 
        Long requestTimeoutMs
    ) {
        
        this.baseUrl = baseUrl;
        
        this.tls = tls;
        
        this.requestTimeoutMs = requestTimeoutMs;
    }
    
    public String baseUrl() {
        return this.baseUrl;
    }
    
    public TlsConfigRecord tls() {
        return this.tls;
    }
    
    public Long requestTimeoutMs() {
        return this.requestTimeoutMs;
    }
    public void setBaseUrl(String baseUrl) {
        this.baseUrl = baseUrl;
    }
    public void setTls(TlsConfigRecord tls) {
        this.tls = tls;
    }
    public void setRequestTimeoutMs(Long requestTimeoutMs) {
        this.requestTimeoutMs = requestTimeoutMs;
    }

    
    
    @Override
    public boolean equals(Object other) {
        if (other instanceof RestClientOptionsRecord) {
            RestClientOptionsRecord t = (RestClientOptionsRecord) other;
            return (
              Objects.equals(baseUrl, t.baseUrl) && 
              
              Objects.equals(tls, t.tls) && 
              
              Objects.equals(requestTimeoutMs, t.requestTimeoutMs)
              
            );
        };
        return false;
    }

    @Override
    public int hashCode() {
        return Objects.hash(baseUrl, tls, requestTimeoutMs);
    }
}


