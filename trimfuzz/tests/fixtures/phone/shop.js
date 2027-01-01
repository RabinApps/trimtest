// A shop in a web view, with two bugs: paying for an empty cart, and sending nothing, which fails after the tap is over.
// For Capacitor.
const cart = [];
let paid = 0;

function pay() {
  const last = cart.pop();
  paid += last.price;
}

async function send() {
  await new Promise((done) => setTimeout(done, 10));
  if (paid === 0) throw new RangeError('nothing to send');
  paid = 0;
}

// Not a bug: the shop handles this error and only tells of it.
function check() {
  try {
    if (cart.length === 0) throw new SyntaxError('handled');
  } catch (error) {
    console.error(error);
    console.error(String(error));
  }
}

const actions = { add: () => cart.push({ price: 3 }), pay, send, check };
for (const [id, action] of Object.entries(actions)) document.getElementById(id).addEventListener('click', action);
