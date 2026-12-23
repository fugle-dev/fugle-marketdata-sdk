package tw.com.fugle.marketdata.generated;


import java.nio.ByteBuffer;

public enum FfiConverterTypeRestClientOptionsRecord implements FfiConverterRustBuffer<RestClientOptionsRecord> {
  INSTANCE;

  @Override
  public RestClientOptionsRecord read(ByteBuffer buf) {
    return new RestClientOptionsRecord(
      FfiConverterOptionalString.INSTANCE.read(buf),
      FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.read(buf),
      FfiConverterOptionalLong.INSTANCE.read(buf)
    );
  }

  @Override
  public long allocationSize(RestClientOptionsRecord value) {
      return (
            FfiConverterOptionalString.INSTANCE.allocationSize(value.baseUrl()) +
            FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.allocationSize(value.tls()) +
            FfiConverterOptionalLong.INSTANCE.allocationSize(value.requestTimeoutMs())
      );
  }

  @Override
  public void write(RestClientOptionsRecord value, ByteBuffer buf) {
      FfiConverterOptionalString.INSTANCE.write(value.baseUrl(), buf);
      FfiConverterOptionalTypeTlsConfigRecord.INSTANCE.write(value.tls(), buf);
      FfiConverterOptionalLong.INSTANCE.write(value.requestTimeoutMs(), buf);
  }
}



