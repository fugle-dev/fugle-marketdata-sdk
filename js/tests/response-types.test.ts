/**
 * Type tests for the intraday REST response types: ts-jest type-checks these
 * literals against index.d.ts, so a type error fails the suite. All payloads
 * are made up.
 */

import type {
  Active,
  Mover,
  SnapshotQuote,
  EtfHoldingsParams,
  InstitutionalTradesParams,
  DirectorHoldingsParams,
  TdccDistributionParams,
  BbResponse,
  CandlesResponse,
  CapitalChange,
  CapitalChangesResponse,
  Dividend,
  DividendsResponse,
  FutOptHistoricalCandle,
  FutOptSubscribeOptions,
  HistoricalCandle,
  ListingApplicant,
  ListingApplicantsResponse,
  MacdDataPoint,
  StockSubscribeOptions,
  StreamingVersionOptions,
  WebSocketMessage,
  FutOptPriceLimitLevel,
  FutOptProduct,
  FutOptQuoteResponse,
  FutOptTickerResponse,
  FutOptTickersResponse,
  ProductsResponse,
  QuoteResponse,
  TickerResponse,
  TradesResponse,
  VolumesResponse,
} from '../index';

// @ts-expect-error declarations without `export` cannot be imported
import type { Timeframe } from '../index';

const id = { date: '2030-01-02', exchange: 'TWSE', symbol: '9999' };

describe('intraday response types', () => {
  it('accepts responses with basic data only', () => {
    const quote: QuoteResponse = { ...id, type: 'EQUITY', change: 0, serial: null };
    const ticker: TickerResponse = { ...id, type: 'EQUITY' };
    const candles: CandlesResponse = { ...id, type: 'EQUITY' };
    const volumes: VolumesResponse = { ...id, type: 'EQUITY' };
    const futopt: FutOptQuoteResponse = { ...id, type: 'FUTURE', total: {} };

    // @ts-expect-error bids is optional
    const bestBid = () => quote.bids[0];
    // @ts-expect-error candle data is optional
    const first = () => candles.data[0];

    expect(bestBid).toThrow(TypeError);
    expect(first).toThrow(TypeError);
    expect([ticker.date, volumes.data, futopt.asks]).toEqual(['2030-01-02', undefined, undefined]);
  });

  it('accepts index responses', () => {
    const quote: QuoteResponse = {
      ...id,
      type: 'INDEX',
      total: { bidOrders: 10, askOrders: 11, bidVolume: 12, askVolume: 13 },
      tradingHalt: { time: 1893546000000000 },
    };
    const ticker: TickerResponse = { ...id, type: 'INDEX', openTime: '09:00:00', closeTime: 'undefined' };
    const candles: CandlesResponse = {
      ...id,
      data: [{ date: '2030-01-02T09:00:00.000+08:00', volume: 1234.5 }],
    };
    const trades: TradesResponse = {
      ...id,
      data: [{ serial: 1, time: 1893546000000000, volume: 1000.5 }],
    };

    // @ts-expect-error an index candle may have no price
    const open: number = candles.data![0].open;

    expect(open).toBeUndefined();
    expect(quote.total?.bidOrders).toBe(10);
    expect(ticker.closeTime).toBe('undefined');
    expect(trades.data[0].price).toBeUndefined();
  });

  it('names the warrant knock prices', () => {
    const warrant: TickerResponse = {
      ...id,
      type: 'WARRANT',
      exercisePrice: 50,
      knockInPrice: 80.5,
      knockOutPrice: 20.5,
    };
    // @ts-expect-error renamed to knockInPrice
    const cap: TickerResponse = { ...id, capPrice: 80.5 };
    // @ts-expect-error renamed to knockOutPrice
    const floor: TickerResponse = { ...id, floorPrice: 20.5 };

    expect([warrant.knockInPrice, warrant.knockOutPrice]).toEqual([80.5, 20.5]);
    expect([cap, floor]).toHaveLength(2);
  });

  it('accepts a futopt trade serial as a string or a number', () => {
    const trades: TradesResponse = {
      ...id,
      type: 'FUTURE',
      data: [
        { price: 100, size: 1, time: 1893546000000000, serial: '00000042' },
        { price: 101, size: 2, time: 1893545999000000, serial: 41 },
      ],
    };

    expect(trades.data.map((t) => t.serial)).toEqual(['00000042', 41]);
  });

  it('accepts a null futopt quote serial', () => {
    const quote: FutOptQuoteResponse = { ...id, type: 'FUTURE', serial: null };

    expect(quote.serial).toBeNull();
  });

  it('types the futopt price limit ladder', () => {
    const ticker: FutOptTickerResponse = {
      symbol: 'ZZFA0',
      priceLimitLevels: [{ level: 1, limitUpPrice: 110, limitDownPrice: 90 }],
    };
    // @ts-expect-error level is a number
    const level: FutOptPriceLimitLevel = { level: '1' };
    // @ts-expect-error level is required
    const unnumbered: FutOptPriceLimitLevel = { limitUpPrice: 110 };

    const limit: number | undefined = ticker.priceLimitLevels?.[0].limitUpPrice;
    expect(limit).toBe(110);
    expect([level, unnumbered]).toHaveLength(2);
  });

  it('matches the futopt products and tickers envelopes', () => {
    const products: ProductsResponse = {
      exchange: 'TAIFEX',
      session: 'REGULAR',
      data: [{ symbol: 'ZZF', endSession: '0' }],
    };
    const tickers: FutOptTickersResponse = {
      exchange: 'TAIFEX',
      session: 'REGULAR',
      date: '2030-01-02',
      product: 'ZZF',
      data: [{ symbol: 'ZZFA0', openDatetime: '2030-01-02T08:45:00+08:00', isSpread: false }],
    };
    // @ts-expect-error products carry no date
    const dated: ProductsResponse = { session: 'REGULAR', data: [], date: '2030-01-02' };
    // @ts-expect-error list items carry no exchange
    const itemExchange = tickers.data[0].exchange;
    // @ts-expect-error list items carry no date
    const itemDate = tickers.data[0].date;
    // @ts-expect-error products carry no exchange
    const productExchange = ({ symbol: 'ZZF' } as FutOptProduct).exchange;
    // @ts-expect-error session is required
    const noSessionProducts: ProductsResponse = { data: [] };
    // @ts-expect-error session is required
    const noSessionTickers: FutOptTickersResponse = { data: [] };

    expect(products.data).toHaveLength(1);
    expect(dated.data).toHaveLength(0);
    expect(tickers.date).toBe('2030-01-02');
    expect([itemExchange, itemDate, productExchange]).toEqual([undefined, undefined, undefined]);
    expect([noSessionProducts, noSessionTickers]).toHaveLength(2);
  });
});

describe('corporate action response types', () => {
  const range = { start_date: '2030-01-01', end_date: '2030-01-31', sort: 'desc' };

  it('narrows capital changes by actionType', () => {
    const base = { symbol: '9999', name: 'X', exchange: 'TWSE', resumeDate: '2030-01-12' };
    const response: CapitalChangesResponse = {
      ...range,
      data: [
        { ...base, actionType: 'capital_reduction', haltDate: '2030-01-02', raw: { reason: 'x' } },
        { ...base, actionType: 'par_value_change', raw: { parValueAfter: 1 } },
        { ...base, actionType: 'etf_split_or_merge', raw: { splitType: '分割' } },
      ],
    };
    const describe = (change: CapitalChange) => {
      switch (change.actionType) {
        case 'capital_reduction':
          return change.raw.reason;
        case 'par_value_change':
          return change.raw.parValueAfter;
        case 'etf_split_or_merge':
          return change.raw.splitType;
      }
    };
    // @ts-expect-error `splitType` needs the ETF split narrowing
    const splitType = () => response.data[0].raw.splitType;

    expect(response.data.map(describe)).toEqual(['x', 1, '分割']);
    expect(splitType()).toBeUndefined();
  });

  it('types dividends', () => {
    const dividend: Dividend = {
      date: '2030-01-02',
      exchange: 'TWSE',
      symbol: '9999',
      name: 'X',
      previousClose: null,
      referencePrice: null,
      dividend: 1,
      dividendType: '息',
      limitUpPrice: null,
      limitDownPrice: null,
      openingReferencePrice: null,
      exdividendReferencePrice: null,
      cashDividend: 1,
      stockDividendShares: null,
    };
    const response: DividendsResponse = { ...range, data: [dividend] };
    // @ts-expect-error a price is null before the ex date
    const price: number = dividend.referencePrice;
    // @ts-expect-error there is no `exDividendDate`
    const old = dividend.exDividendDate;

    expect([response.data.length, price, old]).toEqual([1, null, undefined]);
  });

  it('types listing applicants', () => {
    const applicant: ListingApplicant = {
      symbol: '9999',
      name: 'X',
      exchange: 'TPEx',
      applicationDate: '2030-01-02',
      chairman: 'Y',
      capitalAtApplication: null,
      reviewCommitteeDate: null,
      boardApprovalDate: null,
      contractApprovalDate: null,
      listedDate: null,
      underwriter: null,
      underwritingPrice: null,
      remarks: '',
    };
    const response: ListingApplicantsResponse = { ...range, data: [applicant] };
    // @ts-expect-error there is no `listingDate`
    const old = applicant.listingDate;

    expect([response.data[0].contractFilingDate, old]).toEqual([undefined, undefined]);
  });
});

describe('historical candle and indicator types', () => {
  it('marks filtered and untraded prices', () => {
    const stock: HistoricalCandle = { date: '2030-01-02' };
    const futopt: FutOptHistoricalCandle = {
      date: '2030-01-02',
      open: null,
      high: null,
      low: null,
      close: null,
      change: null,
    };
    // @ts-expect-error `fields` may leave the price out
    const open: number = stock.open;
    // @ts-expect-error a bar without trades has no close
    const close: number | undefined = futopt.close;

    expect([open, close]).toEqual([undefined, null]);
  });

  it('has no histogram or stddev', () => {
    const point: MacdDataPoint = { date: '2030-01-02', macdLine: 1, signalLine: 2 };
    const bands: BbResponse = { symbol: '9999', period: 20, data: [] };
    // @ts-expect-error not returned by the API
    const histogram = point.histogram;
    // @ts-expect-error not returned by the API
    const stddev = bands.stddev;

    expect([histogram, stddev]).toEqual([undefined, undefined]);
  });
});

describe('WebSocket types', () => {
  it('accepts batch subscribe options', () => {
    const stock: StockSubscribeOptions = { channel: 'trades', symbols: ['2330', '2317'] };
    const futopt: FutOptSubscribeOptions = { channel: 'books', symbols: ['TXFA0'] };
    // @ts-expect-error `symbols` is a list
    const bad: StockSubscribeOptions = { channel: 'trades', symbols: '2330' };

    expect([stock.symbol, futopt.symbol, bad.symbols]).toEqual([undefined, undefined, '2330']);
  });

  it('accepts batch acks and error frames', () => {
    const ack: WebSocketMessage = { event: 'subscribed', data: [{ id: 'a', symbol: '2330' }] };
    const error: WebSocketMessage = { event: 'error', code: 1000, data: { message: 'x' } };
    const data: WebSocketMessage = { event: 'data', id: 'a', data: {} };

    expect([Array.isArray(ack.data), error.code, data.id]).toEqual([true, 1000, 'a']);
  });

  it('limits the streaming versions', () => {
    const version: StreamingVersionOptions = { stock: 'v1.0', futopt: 'v1.1' };
    // @ts-expect-error stock serves v1.0 only
    const bad: StreamingVersionOptions = { stock: 'v1.1' };

    expect([version.futopt, bad.stock]).toEqual(['v1.1', 'v1.1']);
  });
});

describe('ownership params and snapshot types', () => {
  it('limits the ownership sort order', () => {
    const sorted: [EtfHoldingsParams, InstitutionalTradesParams, DirectorHoldingsParams, TdccDistributionParams] = [
      { symbol: '9999', sort: 'asc' },
      { symbol: '9999', sort: 'desc' },
      { symbol: '9999', sort: 'asc' },
      { symbol: '9999', sort: 'desc' },
    ];
    // @ts-expect-error not a sort order
    const etf: EtfHoldingsParams = { symbol: '9999', sort: 'up' };
    // @ts-expect-error not a sort order
    const institutional: InstitutionalTradesParams = { symbol: '9999', sort: 'up' };
    // @ts-expect-error not a sort order
    const director: DirectorHoldingsParams = { symbol: '9999', sort: 'up' };
    // @ts-expect-error not a sort order
    const tdcc: TdccDistributionParams = { symbol: '9999', sort: 'up' };

    expect([...sorted, etf, institutional, director, tdcc]).toHaveLength(8);
  });

  it('has an optional lastPrice on snapshot rows', () => {
    const rows: [SnapshotQuote, Mover, Active] = [
      { symbol: '9999', lastPrice: 1 },
      { symbol: '9999', lastPrice: 1 },
      { symbol: '9999' },
    ];
    // @ts-expect-error absent before the first trade
    const price: number = rows[2].lastPrice;

    expect(price).toBeUndefined();
  });
});
