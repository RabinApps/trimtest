import React, { useState } from 'react';
import { Platform, Pressable, StyleSheet, Text, View } from 'react-native';

// On Windows and on a Mac a button offers assistive technology an action only when it has this. On a phone it needs nothing.
const desktop = ['windows', 'macos'].includes(Platform.OS);

// A shop with one bug: paying for an empty cart. For React Native and for Expo.
export default function App() {
  const [cart, setCart] = useState([{ price: 3 }]);

  function add() {
    setCart([...cart, { price: 3 }]);
  }

  function pay() {
    const last = cart[cart.length - 1];
    console.log('paid', last.price);
    setCart(cart.slice(0, -1));
  }

  return (
    <View style={styles.screen}>
      <Button label="Add" action={add} />
      <Button label="Pay" action={pay} />
    </View>
  );
}

function Button({ label, action }) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      style={styles.button}
      onPress={action}
      {...(desktop && { onAccessibilityTap: action })}>
      <Text>{label}</Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, paddingVertical: 60 },
  button: { flex: 1, alignItems: 'center', justifyContent: 'center' },
});
