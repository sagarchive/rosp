package org.rosp.hello;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.widget.TextView;

public class MainActivity extends Activity {
    private int taps;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(R.layout.main);
        Log.i("Hello", "onCreate " + getPackageName());
    }

    public void onTap(View v) {
        taps++;
        TextView greeting = (TextView) findViewById(R.id.greeting);
        greeting.setText(getString(R.string.tap) + " x" + taps);
    }
}
