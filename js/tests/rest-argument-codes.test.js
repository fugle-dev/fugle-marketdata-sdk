/**
 * Arguments the Node binding refuses itself reject with code 1005
 * (docs/errors.md) rather than napi's `'GenericFailure'` (#412). No request
 * is sent: the base URL points at a closed loopback port.
 */

const { RestClient } = require('../');

const client = new RestClient({ apiKey: 'test-key', baseUrl: 'http://127.0.0.1:1' });

const rejected = (call) =>
  call().then(
    () => {
      throw new Error('expected a rejection');
    },
    (err) => err,
  );

async function expectInvalidParameter(call, message) {
  const err = await rejected(call);
  const { code, sourceKind, status, body, requestId, headers } = err;
  expect({ code, sourceKind, status, body, requestId, headers }).toEqual({
    code: 1005,
    sourceKind: 'client',
    status: null,
    body: null,
    requestId: null,
    headers: {},
  });
  expect(err.message.startsWith(message)).toBe(true);
}

describe.each(['capitalChanges', 'dividends', 'listingApplicants'])('corporateActions.%s legacy date form', (name) => {
  const call = (...args) => () => client.stock.corporateActions[name](...args);

  it('with a third argument', async () => {
    await expectInvalidParameter(
      call('2030-01-01', '2030-01-02', '2030-01-03'),
      `\`${name}\` no longer takes \`date\` as its first argument`,
    );
  });

  it('with an undefined first argument', async () => {
    await expectInvalidParameter(
      call(undefined, '2030-01-02'),
      `\`${name}\` got an undefined first argument with a second one`,
    );
  });
});

describe('futopt.intraday positional values', () => {
  const { intraday } = client.futopt;

  it.each([
    ['products', () => intraday.products('BOND')],
    ['tickers', () => intraday.tickers('BOND')],
  ])('%s() with an unknown type', async (_name, call) => {
    await expectInvalidParameter(call, "Invalid type 'BOND': must be 'FUTURE' or 'OPTION'");
  });

  it.each([
    ['products', () => intraday.products('FUTURE', 'Z')],
    ['tickers', () => intraday.tickers('FUTURE', undefined, undefined, 'Z')],
  ])('%s() with an unknown contractType', async (_name, call) => {
    await expectInvalidParameter(call, "Invalid contractType 'Z': must be I/R/B/C/S/E");
  });
});

it('a wrong JavaScript type stays a TypeError', async () => {
  const err = await rejected(() => client.futopt.intraday.products(5));
  // By name: jest's sandbox has its own TypeError.
  expect(err.name).toBe('TypeError');
  expect(err.code).toBeUndefined();
});
