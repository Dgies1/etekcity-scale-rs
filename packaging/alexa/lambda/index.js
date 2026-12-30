// Alexa skill for etekcity-scaled, run as an AWS Lambda function (Node.js).
// Set the three values below, then build the upload zip with
// `npm install --omit=dev && zip -r ../skill.zip index.js package.json node_modules`.
// The skill relays each question to your service's /alexa endpoint and
// speaks the answer.

const Alexa = require('ask-sdk-core');
const https = require('https');

// The public address of the /alexa endpoint, such as
// https://machine.tailnet-name.ts.net:8443/alexa (see the README).
const SCALE_URL = 'https://REPLACE-ME.ts.net:8443/alexa';
// The [alexa] token from the service's configuration.
const SCALE_TOKEN = 'REPLACE-ME';
// Your skill's ID (amzn1.ask.skill....), from the Alexa developer console.
// The function then answers only that skill.
const SKILL_ID = 'REPLACE-ME';

const HELP =
  'You can ask: what was my last weigh-in, how am I doing, how far am I from my goal, ' +
  "what's my body fat, or give me a tip.";

function getJson(url, headers) {
  return new Promise((resolve, reject) => {
    const req = https.get(url, { headers, timeout: 4000 }, (res) => {
      let body = '';
      res.setEncoding('utf8');
      res.on('data', (c) => (body += c));
      res.on('end', () => {
        if (res.statusCode !== 200) return reject(new Error(`HTTP ${res.statusCode}`));
        try {
          resolve(JSON.parse(body));
        } catch (e) {
          reject(e);
        }
      });
    });
    req.on('timeout', () => req.destroy(new Error('timeout')));
    req.on('error', reject);
  });
}

// Minutes east of UTC for an IANA time zone, right now.
function offsetMinutes(timeZone) {
  const now = new Date();
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone, year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
  }).formatToParts(now);
  const get = (t) => Number(parts.find((p) => p.type === t).value);
  const asUtc = Date.UTC(get('year'), get('month') - 1, get('day'), get('hour'), get('minute'), get('second'));
  return Math.round((asUtc - now.getTime()) / 60000);
}

// The Echo's time zone, so answers say "this morning" at the right time.
async function utcOffset(handlerInput) {
  try {
    const system = handlerInput.requestEnvelope.context.System;
    const tz = await getJson(
      `${system.apiEndpoint}/v2/devices/${system.device.deviceId}/settings/System.timeZone`,
      { Authorization: `Bearer ${system.apiAccessToken}` },
    );
    return offsetMinutes(tz);
  } catch (e) {
    console.log('time zone lookup failed', e.message);
    return 0;
  }
}

async function ask(handlerInput, q, metric) {
  const params = new URLSearchParams({ q, utc_offset: String(await utcOffset(handlerInput)) });
  if (metric) params.set('metric', metric);
  try {
    const res = await getJson(`${SCALE_URL}?${params}`, { Authorization: `Bearer ${SCALE_TOKEN}` });
    return res.speech;
  } catch (e) {
    console.log('scale request failed', e.message);
    return "Sorry, I couldn't reach your scale's server right now.";
  }
}

function questionHandler(intentName, q) {
  return {
    canHandle(h) {
      return Alexa.getRequestType(h.requestEnvelope) === 'IntentRequest'
        && Alexa.getIntentName(h.requestEnvelope) === intentName;
    },
    async handle(h) {
      return h.responseBuilder.speak(await ask(h, q)).withShouldEndSession(true).getResponse();
    },
  };
}

const LaunchHandler = {
  canHandle(h) {
    return Alexa.getRequestType(h.requestEnvelope) === 'LaunchRequest';
  },
  async handle(h) {
    const speech = await ask(h, 'last');
    return h.responseBuilder
      .speak(`${speech} What else would you like to know?`)
      .reprompt(HELP)
      .getResponse();
  },
};

const BodyHandler = {
  canHandle(h) {
    return Alexa.getRequestType(h.requestEnvelope) === 'IntentRequest'
      && Alexa.getIntentName(h.requestEnvelope) === 'BodyCompositionIntent';
  },
  async handle(h) {
    const slot = Alexa.getSlot(h.requestEnvelope, 'metric');
    const match = slot && slot.resolutions && slot.resolutions.resolutionsPerAuthority
      && slot.resolutions.resolutionsPerAuthority.find((r) => r.status.code === 'ER_SUCCESS_MATCH');
    const metric = match ? match.values[0].value.id : 'all';
    return h.responseBuilder.speak(await ask(h, 'body', metric)).withShouldEndSession(true).getResponse();
  },
};

const HelpHandler = {
  canHandle(h) {
    return Alexa.getRequestType(h.requestEnvelope) === 'IntentRequest'
      && ['AMAZON.HelpIntent', 'AMAZON.FallbackIntent'].includes(Alexa.getIntentName(h.requestEnvelope));
  },
  handle(h) {
    return h.responseBuilder.speak(HELP).reprompt(HELP).getResponse();
  },
};

const StopHandler = {
  canHandle(h) {
    return Alexa.getRequestType(h.requestEnvelope) === 'IntentRequest'
      && ['AMAZON.CancelIntent', 'AMAZON.StopIntent', 'AMAZON.NavigateHomeIntent']
        .includes(Alexa.getIntentName(h.requestEnvelope));
  },
  handle(h) {
    return h.responseBuilder.speak('Okay.').withShouldEndSession(true).getResponse();
  },
};

const SessionEndedHandler = {
  canHandle(h) {
    return Alexa.getRequestType(h.requestEnvelope) === 'SessionEndedRequest';
  },
  handle(h) {
    return h.responseBuilder.getResponse();
  },
};

const ErrorHandler = {
  canHandle() {
    return true;
  },
  handle(h, error) {
    console.log('error', error.message);
    return h.responseBuilder.speak("Sorry, something went wrong. Please try again.").getResponse();
  },
};

exports.handler = Alexa.SkillBuilders.custom()
  .addRequestHandlers(
    LaunchHandler,
    questionHandler('LastWeighInIntent', 'last'),
    questionHandler('ProgressIntent', 'progress'),
    questionHandler('GoalIntent', 'goal'),
    questionHandler('TipIntent', 'tip'),
    BodyHandler,
    HelpHandler,
    StopHandler,
    SessionEndedHandler,
  )
  .addErrorHandlers(ErrorHandler)
  .withSkillId(SKILL_ID)
  .lambda();
