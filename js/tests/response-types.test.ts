/**
 * Type tests for the intraday REST response types: ts-jest type-checks these
 * literals against index.d.ts, so a type error fails the suite. All payloads
 * are made up.
 */

import type {
  CandlesResponse,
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
